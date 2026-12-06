//! On-demand window gathering and off-screen rescue helpers for the Host desktop.
//! Invoked via `AdminRpcRequest::GatherWindows` over the existing QUIC Admin RPC stream.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl WindowRect {
    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn center(self) -> (i32, i32) {
        (
            self.left + self.width() / 2,
            self.top + self.height() / 2,
        )
    }

    pub fn contains_point(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GatherWindowsResult {
    pub moved: u32,
    pub checked: u32,
}

/// Returns true if point `(cx, cy)` falls inside at least one active monitor rectangle.
pub fn is_point_in_any_monitor(cx: i32, cy: i32, monitors: &[WindowRect]) -> bool {
    monitors.iter().any(|m| m.contains_point(cx, cy))
}

/// Returns true if a window is already comfortably visible inside `dst_mon` (center inside
/// and title bar reachable).
pub fn is_window_inside_monitor(rect: WindowRect, dst_mon: WindowRect) -> bool {
    let (cx, cy) = rect.center();
    dst_mon.contains_point(cx, cy)
        && rect.top >= dst_mon.top - 16
        && rect.top <= dst_mon.bottom - 32
}

/// Compute target `(x, y, w, h)` to place `rect` cleanly inside `dst_work`.
/// Non-resizable windows (`!resizable`) preserve their original width/height and only shift `(x, y)`.
pub fn clamp_window_into_work_area(
    rect: WindowRect,
    dst_work: WindowRect,
    resizable: bool,
) -> (i32, i32, i32, i32) {
    let orig_w = rect.width().max(1);
    let orig_h = rect.height().max(1);
    let work_w = dst_work.width().max(1);
    let work_h = dst_work.height().max(1);

    let (new_w, new_h) = if resizable {
        (orig_w.min(work_w), orig_h.min(work_h))
    } else {
        (orig_w, orig_h)
    };

    let x = if new_w >= work_w {
        dst_work.left
    } else {
        let max_x = dst_work.right - new_w;
        if rect.left >= dst_work.left && rect.left <= max_x {
            rect.left
        } else {
            dst_work.left + (work_w - new_w) / 2
        }
    };

    let y = if new_h >= work_h {
        dst_work.top
    } else {
        let max_y = dst_work.bottom - new_h;
        if rect.top >= dst_work.top && rect.top <= max_y {
            rect.top
        } else {
            dst_work.top + (work_h - new_h) / 2
        }
    };

    (x, y, new_w, new_h)
}

#[cfg(target_os = "windows")]
mod win {
    use super::{
        clamp_window_into_work_area, is_window_inside_monitor, GatherWindowsResult, WindowRect,
    };
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    const GWL_STYLE: i32 = -16;
    const GWL_EXSTYLE: i32 = -20;
    const WS_THICKFRAME: u32 = 0x0004_0000;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_APPWINDOW: u32 = 0x0004_0000;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const GW_OWNER: u32 = 4;
    const WM_NULL: u32 = 0x0000;
    const SMTO_BLOCK: u32 = 0x0001;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;
    const DWMWA_CLOAKED: u32 = 14;
    const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
    const SW_MAXIMIZE: i32 = 3;
    const SW_RESTORE: i32 = 9;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    impl From<Rect> for WindowRect {
        fn from(r: Rect) -> Self {
            Self {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(*mut c_void, isize) -> i32,
            l_param: isize,
        ) -> i32;
        fn IsWindow(hwnd: *mut c_void) -> i32;
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        fn IsIconic(hwnd: *mut c_void) -> i32;
        fn IsZoomed(hwnd: *mut c_void) -> i32;
        fn IsHungAppWindow(hwnd: *mut c_void) -> i32;
        fn GetWindowLongW(hwnd: *mut c_void, n_index: i32) -> i32;
        fn GetClassNameW(hwnd: *mut c_void, lp_class_name: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowRect(hwnd: *mut c_void, lp_rect: *mut Rect) -> i32;
        fn GetWindow(hwnd: *mut c_void, u_cmd: u32) -> *mut c_void;
        fn SendMessageTimeoutW(
            hwnd: *mut c_void,
            msg: u32,
            wparam: usize,
            lparam: isize,
            fu_flags: u32,
            u_timeout: u32,
            lpdw_result: *mut usize,
        ) -> isize;
        fn SetWindowPos(
            hwnd: *mut c_void,
            hwnd_insert_after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
        fn ShowWindow(hwnd: *mut c_void, n_cmd_show: i32) -> i32;
        fn MonitorFromPoint(pt: Point, dw_flags: u32) -> *mut c_void;
        fn GetMonitorInfoW(h_monitor: *mut c_void, lpmi: *mut MonitorInfo) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const i8) -> *mut c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
    }

    fn is_window_cloaked(hwnd: *mut c_void) -> bool {
        type DwmGetAttrFn =
            unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32;
        static DWM_FN: OnceLock<Option<DwmGetAttrFn>> = OnceLock::new();
        let func = *DWM_FN.get_or_init(|| unsafe {
            let dll: Vec<u16> = "dwmapi.dll\0".encode_utf16().collect();
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            let proc_ptr = GetProcAddress(hmod, c"DwmGetWindowAttribute".as_ptr().cast());
            if proc_ptr.is_null() {
                FreeLibrary(hmod);
                return None;
            }
            Some(std::mem::transmute::<*mut c_void, DwmGetAttrFn>(proc_ptr))
        });
        if let Some(f) = func {
            let mut cloaked: u32 = 0;
            let hr = unsafe {
                f(
                    hwnd,
                    DWMWA_CLOAKED,
                    (&mut cloaked as *mut u32) as *mut c_void,
                    std::mem::size_of::<u32>() as u32,
                )
            };
            hr == 0 && cloaked != 0
        } else {
            false
        }
    }

    fn is_shell_chrome_class(hwnd: *mut c_void) -> bool {
        let mut buf = [0u16; 128];
        let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return true;
        }
        let cls = String::from_utf16_lossy(&buf[..len as usize]);
        matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Shell_InputSwitchTopLevelWindow"
                | "Windows.UI.Core.CoreWindow"
                | "Windows.UI.Input.InputSite.WindowClass"
                | "ApplicationFrameInputSinkWindow"
                | "DummyDWMListenerWindow"
                | "EdgeUiInputTopWndClass"
                | "NativeHWNDHost"
                | "TopLevelWindowForOverflowXamlIsland"
                | "Xaml_WindowedPopupClass"
                | "ForegroundStaging"
                | "MultitaskingViewFrame"
                | "TaskListThumbnailWnd"
                | "NotifyIconOverflowWindow"
                | "tooltips_class32"
                | "#32768"
                | "ComboLBox"
                | "MSCTFIME UI"
                | "IME"
        )
    }

    fn is_window_responsive(hwnd: *mut c_void) -> bool {
        unsafe {
            if IsWindow(hwnd) == 0 || IsHungAppWindow(hwnd) != 0 {
                return false;
            }
            let mut res: usize = 0;
            SendMessageTimeoutW(
                hwnd,
                WM_NULL,
                0,
                0,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                120,
                &mut res,
            ) != 0
        }
    }

    fn is_candidate_visible_window(hwnd: *mut c_void) -> bool {
        unsafe {
            if IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                return false;
            }
            if is_shell_chrome_class(hwnd) || is_window_cloaked(hwnd) {
                return false;
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_NOACTIVATE) != 0 {
                return false;
            }
            if (ex & WS_EX_TOOLWINDOW) != 0 && (ex & WS_EX_APPWINDOW) == 0 {
                let owner = GetWindow(hwnd, GW_OWNER);
                if owner.is_null() {
                    return false;
                }
                let mut cls_buf = [0u16; 32];
                let len = GetClassNameW(hwnd, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
                let is_dialog = len > 0
                    && String::from_utf16_lossy(&cls_buf[..len as usize]) == "#32770";
                if !is_dialog {
                    return false;
                }
            }
            true
        }
    }

    unsafe extern "system" fn collect_cb(hwnd: *mut c_void, l_param: isize) -> i32 {
        let list = &mut *(l_param as *mut Vec<*mut c_void>);
        if is_candidate_visible_window(hwnd) {
            list.push(hwnd);
        }
        1
    }

    pub fn gather_windows_to_primary() -> GatherWindowsResult {
        let primary_info = unsafe {
            let hmon = MonitorFromPoint(Point { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            if hmon.is_null() {
                return GatherWindowsResult::default();
            }
            let mut mi = MonitorInfo {
                cb_size: std::mem::size_of::<MonitorInfo>() as u32,
                rc_monitor: Rect::default(),
                rc_work: Rect::default(),
                dw_flags: 0,
            };
            if GetMonitorInfoW(hmon, &mut mi) == 0 {
                return GatherWindowsResult::default();
            }
            mi
        };

        let dst_mon: WindowRect = primary_info.rc_monitor.into();
        let dst_work: WindowRect = primary_info.rc_work.into();

        let mut hwnds: Vec<*mut c_void> = Vec::new();
        unsafe {
            let _ = EnumWindows(collect_cb, (&mut hwnds as *mut Vec<*mut c_void>) as isize);
        }

        let mut result = GatherWindowsResult {
            moved: 0,
            checked: hwnds.len() as u32,
        };

        for hwnd in hwnds {
            if !is_window_responsive(hwnd) {
                continue;
            }
            unsafe {
                let mut r = Rect::default();
                if GetWindowRect(hwnd, &mut r) == 0 {
                    continue;
                }
                let wrect: WindowRect = r.into();
                if wrect.width() < 24 || wrect.height() < 24 {
                    continue;
                }
                if is_window_inside_monitor(wrect, dst_mon) {
                    continue;
                }

                let was_max = IsZoomed(hwnd) != 0;
                if was_max {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let mut restored = Rect::default();
                    let cur_rect = if GetWindowRect(hwnd, &mut restored) != 0 {
                        WindowRect::from(restored)
                    } else {
                        wrect
                    };
                    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                    let resizable = (style & WS_THICKFRAME) != 0;
                    let (nx, ny, nw, nh) = clamp_window_into_work_area(cur_rect, dst_work, resizable);
                    let flags = SWP_NOZORDER
                        | SWP_NOACTIVATE
                        | SWP_FRAMECHANGED
                        | if resizable { 0 } else { SWP_NOSIZE };
                    if SetWindowPos(hwnd, null_mut(), nx, ny, nw, nh, flags) != 0 {
                        let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                        result.moved += 1;
                    }
                } else {
                    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                    let resizable = (style & WS_THICKFRAME) != 0;
                    let (nx, ny, nw, nh) = clamp_window_into_work_area(wrect, dst_work, resizable);
                    let flags = SWP_NOZORDER
                        | SWP_NOACTIVATE
                        | SWP_FRAMECHANGED
                        | if resizable { 0 } else { SWP_NOSIZE };
                    if SetWindowPos(hwnd, null_mut(), nx, ny, nw, nh, flags) != 0 {
                        result.moved += 1;
                    }
                }
            }
        }

        let _ = null::<c_void>();
        result
    }
}

/// Move all visible top-level windows currently outside the primary (streamed) monitor
/// cleanly into the primary monitor's work area.
pub fn gather_windows_to_primary() -> GatherWindowsResult {
    #[cfg(target_os = "windows")]
    {
        win::gather_windows_to_primary()
    }
    #[cfg(not(target_os = "windows"))]
    {
        GatherWindowsResult::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offscreen_point_detection_multi_monitor() {
        let monitors = [
            WindowRect { left: 0, top: 0, right: 2560, bottom: 1440 },
            WindowRect { left: 2560, top: 0, right: 4480, bottom: 1080 },
        ];
        assert!(is_point_in_any_monitor(500, 400, &monitors));
        assert!(is_point_in_any_monitor(3200, 500, &monitors));
        assert!(!is_point_in_any_monitor(-1200, 300, &monitors));
        assert!(!is_point_in_any_monitor(5000, 300, &monitors));
    }

    #[test]
    fn clamp_respects_resizable_and_non_resizable_windows() {
        let work = WindowRect { left: 0, top: 0, right: 1920, bottom: 1040 };

        // Oversized resizable window stranded on removed left monitor -> clamped to work area
        let big = WindowRect { left: -2400, top: 100, right: -200, bottom: 1300 };
        let (x, y, w, h) = clamp_window_into_work_area(big, work, true);
        assert_eq!((x, y, w, h), (0, 0, 1920, 1040));

        // Fixed-size dialog stranded on removed right monitor -> centered, exact size preserved
        let dlg = WindowRect { left: 2800, top: 200, right: 3200, bottom: 500 };
        let (x2, y2, w2, h2) = clamp_window_into_work_area(dlg, work, false);
        assert_eq!((w2, h2), (400, 300));
        assert!(x2 >= work.left && x2 + w2 <= work.right);
        assert!(y2 >= work.top && y2 + h2 <= work.bottom);
    }
}
