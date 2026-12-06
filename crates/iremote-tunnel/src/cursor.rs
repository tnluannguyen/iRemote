use iremote_proto::{
    CURSOR_MODE_LOCAL, CURSOR_MODE_VIDEO, CURSOR_SHAPE_APPSTARTING, CURSOR_SHAPE_ARROW,
    CURSOR_SHAPE_CROSS, CURSOR_SHAPE_CUSTOM_IN_VIDEO, CURSOR_SHAPE_HAND, CURSOR_SHAPE_HIDDEN,
    CURSOR_SHAPE_IBEAM, CURSOR_SHAPE_NO, CURSOR_SHAPE_SIZEALL, CURSOR_SHAPE_SIZENESW,
    CURSOR_SHAPE_SIZENS, CURSOR_SHAPE_SIZENWSE, CURSOR_SHAPE_SIZEWE, CURSOR_SHAPE_UP,
    CURSOR_SHAPE_WAIT,
};
use std::time::Duration;
use tracing::{debug, info, warn};

/// Restore all Windows standard system cursors from the user's current scheme (`SPI_SETCURSORS`).
/// RAM-only OS operation (never touches Registry); safe no-op on non-Windows targets.
pub fn restore_system_cursors() {
    #[cfg(target_os = "windows")]
    win::restore_system_cursors();
}

/// Host-side handler for QUIC bidirectional stream `STREAM_TYPE_CURSOR (0x05)`.
///
/// Protocol:
/// - Client -> Host: 1-byte mode command (`0` = video cursor / Game Mode, `1` = local HW cursor / Desktop Mode).
/// - Host -> Client: 1-byte cursor shape ID (`0` = hidden, `1..=13` = standard Win32 system cursor,
///   `255` = custom/app-drawn cursor rendered in video). Sent immediately on mode `1` activation and
///   thereafter only when the Host cursor shape changes (~60 Hz polling, <0.1% CPU).
///
/// Safety guarantee: `HostCursorSessionGuard` implements `Drop` so ANY stream close, network drop,
/// panic, or switch to mode `0` immediately decrements the active refcount and calls
/// `SystemParametersInfoW(SPI_SETCURSORS, 0, NULL, 0)` once zero clients request hidden Host cursors.
pub async fn run_host_cursor_stream(
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (send.finish(), &mut recv);
        return;
    }

    #[cfg(target_os = "windows")]
    {
        use std::sync::{Arc, Mutex};

        let guard = Arc::new(Mutex::new(win::HostCursorSessionGuard::new()));
        let mut wants_local = false;
        let mut recover_ticks: u8 = 0;
        let mut mode_buf = [0u8; 1];
        let mut last_sent_shape: Option<u8> = None;
        let mut poll_tick = tokio::time::interval(Duration::from_millis(16));
        poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                res = recv.read_exact(&mut mode_buf) => {
                    match res {
                        Ok(()) => {
                            let mode = mode_buf[0];
                            if mode == CURSOR_MODE_LOCAL {
                                wants_local = true;
                                recover_ticks = 0;
                                let g_c = Arc::clone(&guard);
                                let initial = tokio::task::spawn_blocking(move || {
                                    let mut g = g_c.lock().unwrap_or_else(|e| e.into_inner());
                                    if !g.enable() {
                                        return Err(());
                                    }
                                    match win::poll_current_cursor_shape() {
                                        Some(s) => Ok(s),
                                        None => {
                                            g.suspend_for_desktop_switch();
                                            Err(())
                                        }
                                    }
                                })
                                .await
                                .unwrap_or(Err(()));
                                match initial {
                                    Ok(cur_shape) => {
                                        info!("cursor sync: local mode enabled, initial_shape={cur_shape}");
                                        last_sent_shape = Some(cur_shape);
                                        if send.write_all(&[cur_shape]).await.is_err() {
                                            break;
                                        }
                                    }
                                    Err(()) => {
                                        warn!("cursor sync: host cursors unavailable on active desktop -> falling back to video cursor");
                                        last_sent_shape = Some(CURSOR_SHAPE_CUSTOM_IN_VIDEO);
                                        if send.write_all(&[CURSOR_SHAPE_CUSTOM_IN_VIDEO]).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                            } else if mode == CURSOR_MODE_VIDEO {
                                wants_local = false;
                                recover_ticks = 0;
                                let g_c = Arc::clone(&guard);
                                let _ = tokio::task::spawn_blocking(move || {
                                    g_c.lock().unwrap_or_else(|e| e.into_inner()).disable();
                                })
                                .await;
                                last_sent_shape = None;
                            } else {
                                debug!("cursor sync: ignored unknown mode byte 0x{mode:02x}");
                            }
                        }
                        Err(_) => {
                            break;
                        }
                    }
                }
                _ = poll_tick.tick(), if wants_local => {
                    let is_active = guard.lock().unwrap_or_else(|e| e.into_inner()).is_active();
                    if is_active {
                        match win::poll_current_cursor_shape() {
                            Some(cur_shape) => {
                                if last_sent_shape != Some(cur_shape) {
                                    last_sent_shape = Some(cur_shape);
                                    if send.write_all(&[cur_shape]).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            None => {
                                warn!("cursor sync: GetCursorInfo failed mid-session -> restoring host cursors (video cursor fallback)");
                                let g_c = Arc::clone(&guard);
                                let _ = tokio::task::spawn_blocking(move || {
                                    g_c.lock().unwrap_or_else(|e| e.into_inner()).suspend_for_desktop_switch();
                                })
                                .await;
                                recover_ticks = 0;
                                if last_sent_shape != Some(CURSOR_SHAPE_CUSTOM_IN_VIDEO) {
                                    last_sent_shape = Some(CURSOR_SHAPE_CUSTOM_IN_VIDEO);
                                    if send.write_all(&[CURSOR_SHAPE_CUSTOM_IN_VIDEO]).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    } else {
                        // Throttled quiet probe (~480 ms) to auto-restore local HW cursor once active desktop is accessible again.
                        recover_ticks = recover_ticks.wrapping_add(1);
                        if recover_ticks >= 30 {
                            recover_ticks = 0;
                            let g_c = Arc::clone(&guard);
                            let recovered = tokio::task::spawn_blocking(move || {
                                if !win::can_query_cursor_info() {
                                    return None;
                                }
                                let mut g = g_c.lock().unwrap_or_else(|e| e.into_inner());
                                if !g.enable() {
                                    return None;
                                }
                                match win::poll_current_cursor_shape() {
                                    Some(s) => Some(s),
                                    None => {
                                        g.suspend_for_desktop_switch();
                                        None
                                    }
                                }
                            })
                            .await
                            .ok()
                            .flatten();
                            if let Some(cur_shape) = recovered {
                                info!("cursor sync: local mode recovered, shape={cur_shape}");
                                last_sent_shape = Some(cur_shape);
                                if send.write_all(&[cur_shape]).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        // Guard drops right here on blocking thread -> restores system cursors immediately if refcount reaches 0.
        let _ = tokio::task::spawn_blocking(move || {
            guard.lock().unwrap_or_else(|e| e.into_inner()).disable();
        })
        .await;
        let _ = send.finish();
        info!("host cursor sync stream closed cleanly");
    }
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::{Mutex, OnceLock};

    const SM_CXCURSOR: i32 = 13;
    const SM_CYCURSOR: i32 = 14;
    const IMAGE_CURSOR: u32 = 2;
    const LR_SHARED: u32 = 0x0000_8000;
    const SPI_SETCURSORS: u32 = 0x0057;
    const CURSOR_SHOWING: u32 = 0x0000_0001;

    /// Exact Win32 `OCR_*` OEM system cursor resource IDs paired with our 1-byte protocol shape IDs.
    pub(crate) const STANDARD_CURSORS: [(u32, u8); 13] = [
        (32512, CURSOR_SHAPE_ARROW),       // OCR_NORMAL      / IDC_ARROW
        (32513, CURSOR_SHAPE_IBEAM),       // OCR_IBEAM       / IDC_IBEAM
        (32514, CURSOR_SHAPE_WAIT),        // OCR_WAIT        / IDC_WAIT
        (32515, CURSOR_SHAPE_CROSS),       // OCR_CROSS       / IDC_CROSS
        (32516, CURSOR_SHAPE_UP),          // OCR_UP          / IDC_UPARROW
        (32642, CURSOR_SHAPE_SIZENWSE),    // OCR_SIZENWSE    / IDC_SIZENWSE
        (32643, CURSOR_SHAPE_SIZENESW),    // OCR_SIZENESW    / IDC_SIZENESW
        (32644, CURSOR_SHAPE_SIZEWE),      // OCR_SIZEWE      / IDC_SIZEWE
        (32645, CURSOR_SHAPE_SIZENS),      // OCR_SIZENS      / IDC_SIZENS
        (32646, CURSOR_SHAPE_SIZEALL),     // OCR_SIZEALL     / IDC_SIZEALL
        (32648, CURSOR_SHAPE_NO),          // OCR_NO          / IDC_NO
        (32649, CURSOR_SHAPE_HAND),        // OCR_HAND        / IDC_HAND
        (32650, CURSOR_SHAPE_APPSTARTING), // OCR_APPSTARTING / IDC_APPSTARTING
    ];

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct CursorInfo {
        cb_size: u32,
        flags: u32,
        h_cursor: *mut c_void,
        pt_screen_pos: Point,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn CreateCursor(
            h_inst: *mut c_void,
            x_hot_spot: i32,
            y_hot_spot: i32,
            n_width: i32,
            n_height: i32,
            pv_and_plane: *const u8,
            pv_xor_plane: *const u8,
        ) -> *mut c_void;
        fn DestroyCursor(h_cursor: *mut c_void) -> i32;
        fn SetSystemCursor(hcur: *mut c_void, id: u32) -> i32;
        fn LoadImageW(
            h_inst: *mut c_void,
            name: *const u16,
            img_type: u32,
            cx: i32,
            cy: i32,
            fu_load: u32,
        ) -> *mut c_void;
        fn GetCursorInfo(pci: *mut CursorInfo) -> i32;
        fn SystemParametersInfoW(
            ui_action: u32,
            ui_param: u32,
            pv_param: *mut c_void,
            f_win_ini: u32,
        ) -> i32;
    }

    #[derive(Default)]
    struct HostCursorGlobal {
        active_clients: usize,
        table_installed: bool,
        /// Captured `(HCURSOR as isize, shape_id)` pairs (both pre- and post-`SetSystemCursor`).
        handle_table: Vec<(isize, u8)>,
    }

    static GLOBAL: OnceLock<Mutex<HostCursorGlobal>> = OnceLock::new();

    fn global_state() -> &'static Mutex<HostCursorGlobal> {
        GLOBAL.get_or_init(|| Mutex::new(HostCursorGlobal::default()))
    }

    pub(crate) fn restore_system_cursors() {
        let ok = unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, null_mut(), 0) };
        debug!("restore_system_cursors(SPI_SETCURSORS) ok={}", ok != 0);
    }

    fn load_shared_oem_cursor(ocr_id: u32) -> *mut c_void {
        unsafe {
            LoadImageW(
                null_mut(),
                ocr_id as usize as *const u16,
                IMAGE_CURSOR,
                0,
                0,
                LR_SHARED,
            )
        }
    }

    fn create_transparent_cursor() -> *mut c_void {
        // Per Microsoft Learn: CreateCursor width & height MUST match SM_CXCURSOR x SM_CYCURSOR.
        let cx = unsafe { GetSystemMetrics(SM_CXCURSOR) };
        let cy = unsafe { GetSystemMetrics(SM_CYCURSOR) };
        let w = if cx > 0 && cx <= 256 { cx } else { 32 };
        let h = if cy > 0 && cy <= 256 { cy } else { 32 };
        // Win32 monochrome mask scanlines are 16-bit (WORD) aligned.
        let row_bytes = (((w + 15) / 16) * 2) as usize;
        let total = row_bytes * (h as usize);
        let and_mask = vec![0xFFu8; total];
        let xor_mask = vec![0x00u8; total];
        unsafe { CreateCursor(null_mut(), 0, 0, w, h, and_mask.as_ptr(), xor_mask.as_ptr()) }
    }

    fn record_oem_handles(out: &mut Vec<(isize, u8)>) {
        for &(ocr_id, shape_id) in &STANDARD_CURSORS {
            let h = load_shared_oem_cursor(ocr_id);
            if !h.is_null() {
                let key = h as isize;
                if !out.iter().any(|&(k, _)| k == key) {
                    out.push((key, shape_id));
                }
            }
        }
    }

    pub(crate) fn can_query_cursor_info() -> bool {
        let mut ci = CursorInfo {
            cb_size: std::mem::size_of::<CursorInfo>() as u32,
            flags: 0,
            h_cursor: null_mut(),
            pt_screen_pos: Point::default(),
        };
        unsafe { GetCursorInfo(&mut ci) != 0 }
    }

    fn install_transparent_system_cursors() -> Option<Vec<(isize, u8)>> {
        // Guard: SetSystemCursor affects the entire WinSta0 cursor table even when called from a
        // non-input desktop, whereas GetCursorInfo fails with ERROR_ACCESS_DENIED (5). Never install
        // transparent host cursors unless GetCursorInfo is verified working on the active desktop.
        if !can_query_cursor_info() {
            warn!("GetCursorInfo unavailable on current desktop -> refusing transparent host cursors");
            return None;
        }

        let mut table: Vec<(isize, u8)> = Vec::with_capacity(26);
        // Capture existing shared OEM cursor handles BEFORE replacement.
        record_oem_handles(&mut table);

        let mut replaced_count = 0usize;
        for &(ocr_id, _shape_id) in &STANDARD_CURSORS {
            let hcur = create_transparent_cursor();
            if hcur.is_null() {
                warn!("CreateCursor failed for ocr_id={ocr_id}");
                continue;
            }
            // On success Windows takes ownership and destroys `hcur`; on failure we destroy it.
            let ok = unsafe { SetSystemCursor(hcur, ocr_id) };
            if ok != 0 {
                replaced_count += 1;
            } else {
                unsafe {
                    DestroyCursor(hcur);
                }
                warn!("SetSystemCursor failed for ocr_id={ocr_id}");
            }
        }

        if replaced_count == 0 {
            restore_system_cursors();
            return None;
        }

        // Capture shared OEM cursor handles AFTER replacement too (if OS changed handle values).
        record_oem_handles(&mut table);
        info!(
            "installed transparent host system cursors (replaced={replaced_count}/13, tracked_handles={})",
            table.len()
        );
        Some(table)
    }

    pub(crate) fn poll_current_cursor_shape() -> Option<u8> {
        let mut ci = CursorInfo {
            cb_size: std::mem::size_of::<CursorInfo>() as u32,
            flags: 0,
            h_cursor: null_mut(),
            pt_screen_pos: Point::default(),
        };
        let ok = unsafe { GetCursorInfo(&mut ci) };
        if ok == 0 {
            return None;
        }
        if (ci.flags & CURSOR_SHOWING) == 0 || ci.h_cursor.is_null() {
            return Some(CURSOR_SHAPE_HIDDEN);
        }
        let target = ci.h_cursor as isize;
        let guard = global_state().lock().unwrap_or_else(|e| e.into_inner());
        for &(h, shape_id) in &guard.handle_table {
            if h == target {
                return Some(shape_id);
            }
        }
        drop(guard);

        // Secondary direct check against live LoadImageW(LR_SHARED) in case Windows refreshed an OEM handle.
        for &(ocr_id, shape_id) in &STANDARD_CURSORS {
            let h = load_shared_oem_cursor(ocr_id);
            if !h.is_null() && (h as isize) == target {
                return Some(shape_id);
            }
        }
        Some(CURSOR_SHAPE_CUSTOM_IN_VIDEO)
    }

    pub(crate) struct HostCursorSessionGuard {
        active: bool,
    }

    impl HostCursorSessionGuard {
        pub(crate) fn new() -> Self {
            Self { active: false }
        }

        pub(crate) fn is_active(&self) -> bool {
            self.active
        }

        pub(crate) fn enable(&mut self) -> bool {
            let mut g = global_state().lock().unwrap_or_else(|e| e.into_inner());
            if !g.table_installed {
                let Some(table) = install_transparent_system_cursors() else {
                    return false;
                };
                g.handle_table = table;
                g.table_installed = true;
            }
            if !self.active {
                g.active_clients += 1;
                self.active = true;
            }
            true
        }

        pub(crate) fn disable(&mut self) {
            if !self.active {
                return;
            }
            self.active = false;
            let mut g = global_state().lock().unwrap_or_else(|e| e.into_inner());
            g.active_clients = g.active_clients.saturating_sub(1);
            if g.active_clients == 0 && g.table_installed {
                g.handle_table.clear();
                g.table_installed = false;
                restore_system_cursors();
            }
        }

        pub(crate) fn suspend_for_desktop_switch(&mut self) {
            if self.active {
                self.active = false;
                let mut g = global_state().lock().unwrap_or_else(|e| e.into_inner());
                g.active_clients = g.active_clients.saturating_sub(1);
                g.handle_table.clear();
                g.table_installed = false;
                restore_system_cursors();
            }
        }
    }

    impl Drop for HostCursorSessionGuard {
        fn drop(&mut self) {
            self.disable();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::collections::HashSet;

        #[test]
        fn win32_system_cursor_hide_identify_and_restore() {
            // Verify SM_CXCURSOR x SM_CYCURSOR transparent cursor creation succeeds.
            let probe = create_transparent_cursor();
            assert!(!probe.is_null(), "CreateCursor at SM_CXCURSOR x SM_CYCURSOR failed");
            unsafe {
                DestroyCursor(probe);
            }

            // Capture pre-handles for all 13 standard OEM cursors.
            let pre: Vec<(u32, isize)> = STANDARD_CURSORS
                .iter()
                .map(|&(ocr, _)| (ocr, load_shared_oem_cursor(ocr) as isize))
                .collect();
            for &(ocr, h) in &pre {
                assert!(h != 0, "LoadImageW(LR_SHARED) returned NULL for ocr={ocr}");
            }
            let unique_pre: HashSet<isize> = pre.iter().map(|&(_, h)| h).collect();
            assert_eq!(
                unique_pre.len(),
                13,
                "Expected 13 distinct OEM system cursor handles before replacement"
            );

            // Activate RAII guard -> installs 13 transparent cursors only when GetCursorInfo is available.
            if !can_query_cursor_info() {
                let mut guard = HostCursorSessionGuard::new();
                assert!(
                    !guard.enable(),
                    "HostCursorSessionGuard::enable() must refuse when GetCursorInfo is unavailable"
                );
                assert!(poll_current_cursor_shape().is_none());
            } else {
                {
                    let mut guard = HostCursorSessionGuard::new();
                    assert!(guard.enable(), "HostCursorSessionGuard::enable() failed");

                    let post: Vec<(u32, isize)> = STANDARD_CURSORS
                        .iter()
                        .map(|&(ocr, _)| (ocr, load_shared_oem_cursor(ocr) as isize))
                        .collect();
                    let unique_post: HashSet<isize> = post.iter().map(|&(_, h)| h).collect();
                    assert_eq!(
                        unique_post.len(),
                        13,
                        "Expected 13 distinct OEM system cursor handles after SetSystemCursor"
                    );
                    let handles_unchanged = pre == post;

                    // Poll current live desktop cursor shape (validates GetCursorInfo + handle lookup).
                    let shape = poll_current_cursor_shape().expect("poll_current_cursor_shape returned None");
                    println!(
                        "WIN32_CURSOR_TEST_OK pre==post={} polled_shape={} tracked={}",
                        handles_unchanged,
                        shape,
                        global_state().lock().unwrap().handle_table.len()
                    );
                    assert!(
                        shape == CURSOR_SHAPE_HIDDEN
                            || (1..=13).contains(&shape)
                            || shape == CURSOR_SHAPE_CUSTOM_IN_VIDEO
                    );
                }
            }
            // Guard dropped -> SPI_SETCURSORS restored defaults and refcount is 0.
            let g = global_state().lock().unwrap();
            assert_eq!(g.active_clients, 0);
            assert!(g.handle_table.is_empty());
        }
    }
}
