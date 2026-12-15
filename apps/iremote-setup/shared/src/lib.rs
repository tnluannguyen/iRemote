use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const STREAM_MAGIC: &[u8; 8] = b"IRPK120\0";
const TRAILER_MAGIC: &[u8; 8] = b"IRPKEND!";
const TRAILER_LEN: u64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupKind {
    Host,
    Client,
}

impl SetupKind {
    pub fn app_name(self) -> &'static str {
        match self {
            SetupKind::Host => "iShine",
            SetupKind::Client => "iRemote",
        }
    }

    pub fn install_dir(self) -> &'static str {
        match self {
            SetupKind::Host => r"C:\Program Files\iShine",
            SetupKind::Client => r"C:\Program Files\iRemote",
        }
    }

    pub fn main_exe_name(self) -> &'static str {
        match self {
            SetupKind::Host => "iShine.exe",
            SetupKind::Client => "iRemote.exe",
        }
    }

    pub fn uninstall_reg_key(self) -> &'static str {
        match self {
            SetupKind::Host => r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\iShine",
            SetupKind::Client => {
                r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\iRemote"
            }
        }
    }
}

/// Recursively collect all files inside `root` as `(relative_forward_slash_path, absolute_path)`.
fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(io::Error::other)?
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

/// Pack `source_dir` into a self-extracting setup executable by appending a GZIP `.irpk` payload
/// and 24-byte trailer onto `stub_exe`.
pub fn pack_installer(stub_exe: &Path, source_dir: &Path, output_exe: &Path) -> io::Result<(u32, u64)> {
    let mut files = Vec::new();
    collect_files(source_dir, source_dir, &mut files)?;

    if let Some(parent) = output_exe.parent() {
        fs::create_dir_all(parent)?;
    }

    let stub_bytes = fs::read(stub_exe)?;
    let payload_offset = stub_bytes.len() as u64;

    let mut out = File::create(output_exe)?;
    out.write_all(&stub_bytes)?;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(STREAM_MAGIC)?;
    encoder.write_all(&(files.len() as u32).to_le_bytes())?;

    for (rel, full_path) in &files {
        let rel_bytes = rel.as_bytes();
        if rel_bytes.len() > u16::MAX as usize {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "relative path too long"));
        }
        let meta = fs::metadata(full_path)?;
        let size = meta.len();
        encoder.write_all(&(rel_bytes.len() as u16).to_le_bytes())?;
        encoder.write_all(rel_bytes)?;
        encoder.write_all(&size.to_le_bytes())?;
        let mut src = File::open(full_path)?;
        io::copy(&mut src, &mut encoder)?;
    }

    let compressed = encoder.finish()?;
    let payload_len = compressed.len() as u64;
    out.write_all(&compressed)?;
    out.write_all(&payload_offset.to_le_bytes())?;
    out.write_all(&payload_len.to_le_bytes())?;
    out.write_all(TRAILER_MAGIC)?;
    out.flush()?;

    Ok((files.len() as u32, payload_offset + payload_len + TRAILER_LEN))
}

#[derive(Debug, Clone, Copy)]
pub struct PayloadTrailer {
    pub payload_offset: u64,
    pub payload_len: u64,
}

pub fn read_trailer(file: &mut File) -> io::Result<PayloadTrailer> {
    let total_len = file.metadata()?.len();
    if total_len < TRAILER_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "missing installer payload"));
    }
    file.seek(SeekFrom::End(-(TRAILER_LEN as i64)))?;
    let mut buf = [0u8; 24];
    file.read_exact(&mut buf)?;
    if &buf[16..24] != TRAILER_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid installer payload signature",
        ));
    }
    let payload_offset = u64::from_le_bytes(buf[0..8].try_into().unwrap());
    let payload_len = u64::from_le_bytes(buf[8..16].try_into().unwrap());
    let expected_total = payload_offset
        .checked_add(payload_len)
        .and_then(|v| v.checked_add(TRAILER_LEN));
    if expected_total != Some(total_len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "corrupted installer payload offsets",
        ));
    }
    Ok(PayloadTrailer {
        payload_offset,
        payload_len,
    })
}

/// Normalize a Windows path string for case-insensitive prefix comparisons.
fn normalize_path_cmp(p: &Path) -> String {
    let mut s = p.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    while s.ends_with('\\') && s.len() > 3 {
        s.pop();
    }
    s
}

/// Returns true if `path` is equal to or strictly inside `base_dir` (case-insensitive).
pub fn is_path_inside(path: &Path, base_dir: &Path) -> bool {
    let p = normalize_path_cmp(path);
    let b = normalize_path_cmp(base_dir);
    if p == b {
        return true;
    }
    let prefix = if b.ends_with('\\') { b } else { format!("{b}\\") };
    p.starts_with(&prefix)
}

/// Returns true if `exe_path` contains a valid embedded `.irpk` installer payload trailer.
pub fn has_valid_payload(exe_path: &Path) -> bool {
    File::open(exe_path)
        .and_then(|mut f| read_trailer(&mut f))
        .is_ok()
}

/// Decide whether the current invocation should run in Uninstall mode:
/// - Explicit `--uninstall` / `/uninstall` flag, OR
/// - Executable basename is `uninstall.exe` (allows double-clicking directly in Explorer), OR
/// - Executable lives inside `install_dir` and has no embedded `.irpk` payload.
pub fn should_run_as_uninstaller(args: &[String], current_exe: &Path, install_dir: &Path) -> bool {
    if args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--uninstall") || a.eq_ignore_ascii_case("/uninstall"))
    {
        return true;
    }
    if let Some(fname) = current_exe.file_name().and_then(|n| n.to_str()) {
        if fname.eq_ignore_ascii_case("uninstall.exe") {
            return true;
        }
    }
    is_path_inside(current_exe, install_dir) && !has_valid_payload(current_exe)
}

/// Recursively clear the Read-Only attribute on all files and subdirectories inside `dir`.
pub fn clear_readonly_recursive(dir: &Path) {
    if let Ok(meta) = fs::metadata(dir) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(dir, perms);
        }
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&p) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = fs::set_permissions(&p, perms);
            }
            if meta.is_dir() && !meta.file_type().is_symlink() {
                clear_readonly_recursive(&p);
            }
        }
    }
}

/// Extract embedded `.irpk` payload into `dest_dir`, preserving optional config paths if already present.
pub fn extract_payload<F>(
    exe_path: &Path,
    dest_dir: &Path,
    preserve_if_exists: &[&str],
    mut on_progress: F,
) -> io::Result<(PayloadTrailer, u64)>
where
    F: FnMut(u32, u32, &str),
{
    let mut file = File::open(exe_path)?;
    let trailer = read_trailer(&mut file)?;
    file.seek(SeekFrom::Start(trailer.payload_offset))?;
    let limited = file.take(trailer.payload_len);
    let mut decoder = GzDecoder::new(limited);

    let mut magic = [0u8; 8];
    decoder.read_exact(&mut magic)?;
    if &magic != STREAM_MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad archive header"));
    }

    let mut count_buf = [0u8; 4];
    decoder.read_exact(&mut count_buf)?;
    let file_count = u32::from_le_bytes(count_buf);
    let mut total_bytes: u64 = 0;

    fs::create_dir_all(dest_dir)?;

    for idx in 0..file_count {
        let mut plen_buf = [0u8; 2];
        decoder.read_exact(&mut plen_buf)?;
        let plen = u16::from_le_bytes(plen_buf) as usize;

        let mut path_bytes = vec![0u8; plen];
        decoder.read_exact(&mut path_bytes)?;
        let rel_path = String::from_utf8(path_bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf-8 entry path"))?;

        // Reject any path traversal or absolute path (forward or backslash).
        if rel_path.is_empty()
            || rel_path.starts_with('/')
            || rel_path.starts_with('\\')
            || rel_path.contains("..")
            || rel_path.contains(':')
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "unsafe archive entry path"));
        }

        let mut size_buf = [0u8; 8];
        decoder.read_exact(&mut size_buf)?;
        let file_size = u64::from_le_bytes(size_buf);
        total_bytes = total_bytes.checked_add(file_size).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "installer archive size overflow")
        })?;

        let target = dest_dir.join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        let skip = target.exists()
            && preserve_if_exists
                .iter()
                .any(|p| p.eq_ignore_ascii_case(&rel_path));

        if skip {
            let mut limited_entry = (&mut decoder).take(file_size);
            let copied = io::copy(&mut limited_entry, &mut io::sink())?;
            if copied != file_size {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("truncated archive entry: {rel_path}"),
                ));
            }
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out = File::create(&target)?;
            let mut limited_entry = (&mut decoder).take(file_size);
            let copied = io::copy(&mut limited_entry, &mut out)?;
            if copied != file_size {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("truncated archive entry: {rel_path}"),
                ));
            }
        }

        on_progress(idx + 1, file_count, &rel_path);
    }

    Ok((trailer, total_bytes))
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::ptr::{null, null_mut};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // MessageBox flags
    const MB_OK: u32 = 0x0000_0000;
    const MB_YESNO: u32 = 0x0000_0004;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_ICONINFORMATION: u32 = 0x0000_0040;
    const IDYES: i32 = 6;

    // Window & Progress constants
    const WS_OVERLAPPED: u32 = 0x0000_0000;
    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_SYSMENU: u32 = 0x0008_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_CHILD: u32 = 0x4000_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const SW_SHOW: i32 = 5;
    const PM_REMOVE: u32 = 0x0001;
    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;
    const COLOR_WINDOW: usize = 5;
    const WM_CLOSE: u32 = 0x0010;
    const WM_SETFONT: u32 = 0x0030;
    const PBM_SETRANGE32: u32 = 0x0406;
    const PBM_SETPOS: u32 = 0x0402;
    const ICC_PROGRESS_CLASS: u32 = 0x0000_0020;

    #[repr(C)]
    struct InitCommonControlsExData {
        dw_size: u32,
        dw_icc: u32,
    }

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: *mut c_void,
        h_icon: *mut c_void,
        h_cursor: *mut c_void,
        hbr_background: *mut c_void,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: *mut c_void,
    }

    #[repr(C)]
    struct Msg {
        hwnd: *mut c_void,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, flags: u32) -> i32;
        fn RegisterClassExW(wc: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: *mut c_void,
            menu: *mut c_void,
            instance: *mut c_void,
            param: *mut c_void,
        ) -> *mut c_void;
        fn ShowWindow(hwnd: *mut c_void, cmd_show: i32) -> i32;
        fn UpdateWindow(hwnd: *mut c_void) -> i32;
        fn DestroyWindow(hwnd: *mut c_void) -> i32;
        fn DefWindowProcW(hwnd: *mut c_void, msg: u32, w: usize, l: isize) -> isize;
        fn PeekMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32, remove: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn SendMessageW(hwnd: *mut c_void, msg: u32, w: usize, l: isize) -> isize;
        fn SetWindowTextW(hwnd: *mut c_void, text: *const u16) -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
        fn LoadCursorW(instance: *mut c_void, name: *const u16) -> *mut c_void;
    }

    const MOVEFILE_DELAY_UNTIL_REBOOT: u32 = 0x0000_0004;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn MoveFileExW(existing_name: *const u16, new_name: *const u16, flags: u32) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateFontW(
            height: i32,
            width: i32,
            escapement: i32,
            orientation: i32,
            weight: i32,
            italic: u32,
            underline: u32,
            strikeout: u32,
            charset: u32,
            out_precision: u32,
            clip_precision: u32,
            quality: u32,
            pitch_and_family: u32,
            face_name: *const u16,
        ) -> *mut c_void;
        fn DeleteObject(obj: *mut c_void) -> i32;
    }

    #[link(name = "comctl32")]
    extern "system" {
        fn InitCommonControlsEx(icc: *const InitCommonControlsExData) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn msg_yes_no(title: &str, body: &str) -> bool {
        let t = wide(title);
        let b = wide(body);
        unsafe { MessageBoxW(null_mut(), b.as_ptr(), t.as_ptr(), MB_YESNO | MB_ICONINFORMATION) == IDYES }
    }

    fn msg_info(title: &str, body: &str) {
        let t = wide(title);
        let b = wide(body);
        unsafe {
            MessageBoxW(null_mut(), b.as_ptr(), t.as_ptr(), MB_OK | MB_ICONINFORMATION);
        }
    }

    fn msg_error(title: &str, body: &str) {
        let t = wide(title);
        let b = wide(body);
        unsafe {
            MessageBoxW(null_mut(), b.as_ptr(), t.as_ptr(), MB_OK | MB_ICONERROR);
        }
    }

    unsafe extern "system" fn wnd_proc(hwnd: *mut c_void, msg: u32, w: usize, l: isize) -> isize {
        if msg == WM_CLOSE {
            // Prevent premature destruction of the progress window while installation/uninstallation is in flight
            return 0;
        }
        DefWindowProcW(hwnd, msg, w, l)
    }

    struct ProgressWindow {
        hwnd: *mut c_void,
        label: *mut c_void,
        bar: *mut c_void,
        font: *mut c_void,
    }

    impl ProgressWindow {
        fn open(title: &str, initial_status: &str) -> Self {
            unsafe {
                let icc = InitCommonControlsExData {
                    dw_size: std::mem::size_of::<InitCommonControlsExData>() as u32,
                    dw_icc: ICC_PROGRESS_CLASS,
                };
                InitCommonControlsEx(&icc);

                let hinst = GetModuleHandleW(null());
                let cls_name = wide("iRemoteSetupProgressWnd");
                let wc = WndClassExW {
                    cb_size: std::mem::size_of::<WndClassExW>() as u32,
                    style: 0,
                    lpfn_wnd_proc: wnd_proc,
                    cb_cls_extra: 0,
                    cb_wnd_extra: 0,
                    h_instance: hinst,
                    h_icon: null_mut(),
                    h_cursor: LoadCursorW(null_mut(), 32512 as *const u16),
                    hbr_background: (COLOR_WINDOW + 1) as *mut c_void,
                    lpsz_menu_name: null(),
                    lpsz_class_name: cls_name.as_ptr(),
                    h_icon_sm: null_mut(),
                };
                RegisterClassExW(&wc);

                let w = 460;
                let h = 152;
                let sx = GetSystemMetrics(SM_CXSCREEN);
                let sy = GetSystemMetrics(SM_CYSCREEN);
                let x = (sx - w) / 2;
                let y = (sy - h) / 2;

                let title_w = wide(title);
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST,
                    cls_name.as_ptr(),
                    title_w.as_ptr(),
                    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
                    x,
                    y,
                    w,
                    h,
                    null_mut(),
                    null_mut(),
                    hinst,
                    null_mut(),
                );

                let font_name = wide("Segoe UI");
                let font = CreateFontW(
                    -15,
                    0,
                    0,
                    0,
                    400,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    5,
                    0,
                    font_name.as_ptr(),
                );

                let static_cls = wide("STATIC");
                let init_w = wide(initial_status);
                let label = CreateWindowExW(
                    0,
                    static_cls.as_ptr(),
                    init_w.as_ptr(),
                    WS_CHILD | WS_VISIBLE,
                    22,
                    22,
                    405,
                    26,
                    hwnd,
                    null_mut(),
                    hinst,
                    null_mut(),
                );
                SendMessageW(label, WM_SETFONT, font as usize, 1);

                let prog_cls = wide("msctls_progress32");
                let bar = CreateWindowExW(
                    0,
                    prog_cls.as_ptr(),
                    null(),
                    WS_CHILD | WS_VISIBLE,
                    22,
                    58,
                    405,
                    24,
                    hwnd,
                    null_mut(),
                    hinst,
                    null_mut(),
                );
                SendMessageW(bar, PBM_SETRANGE32, 0, 100);
                SendMessageW(bar, PBM_SETPOS, 5, 0);

                ShowWindow(hwnd, SW_SHOW);
                UpdateWindow(hwnd);
                let pw = Self {
                    hwnd,
                    label,
                    bar,
                    font,
                };
                pw.pump();
                pw
            }
        }

        fn update(&self, pct: usize, status: &str) {
            unsafe {
                let s = wide(status);
                SetWindowTextW(self.label, s.as_ptr());
                SendMessageW(self.bar, PBM_SETPOS, pct.min(100), 0);
            }
            self.pump();
        }

        fn pump(&self) {
            unsafe {
                let mut msg = std::mem::zeroed::<Msg>();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }

    impl Drop for ProgressWindow {
        fn drop(&mut self) {
            unsafe {
                if !self.hwnd.is_null() {
                    DestroyWindow(self.hwnd);
                }
                if !self.font.is_null() {
                    DeleteObject(self.font);
                }
            }
        }
    }

    fn silent_cmd(program: &str) -> Command {
        let mut c = Command::new(program);
        c.creation_flags(CREATE_NO_WINDOW);
        c
    }

    fn run_ok(program: &str, args: &[&str]) -> bool {
        matches!(silent_cmd(program).args(args).output(), Ok(o) if o.status.success())
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WinGuid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CryptoApiBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CryptAlgorithmIdentifier {
        psz_obj_id: *mut u8,
        parameters: CryptoApiBlob,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CryptBitBlob {
        cb_data: u32,
        pb_data: *mut u8,
        c_unused_bits: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CertPublicKeyInfo {
        algorithm: CryptAlgorithmIdentifier,
        public_key: CryptBitBlob,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct CertInfo {
        dw_version: u32,
        serial_number: CryptoApiBlob,
        signature_algorithm: CryptAlgorithmIdentifier,
        issuer: CryptoApiBlob,
        not_before: FileTime,
        not_after: FileTime,
        subject: CryptoApiBlob,
        subject_public_key_info: CertPublicKeyInfo,
        issuer_unique_id: CryptBitBlob,
        subject_unique_id: CryptBitBlob,
        c_extension: u32,
        rg_extension: *mut c_void,
    }

    #[repr(C)]
    struct CmsgSignerInfoPrefix {
        dw_version: u32,
        issuer: CryptoApiBlob,
        serial_number: CryptoApiBlob,
    }

    #[repr(C)]
    struct WinTrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: *const u16,
        h_file: *mut c_void,
        pg_known_subject: *mut WinGuid,
    }

    #[repr(C)]
    struct WinTrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_file: *mut WinTrustFileInfo,
        dw_state_action: u32,
        h_wvt_state_data: *mut c_void,
        pwsz_url_reference: *mut u16,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }

    #[link(name = "wintrust")]
    extern "system" {
        fn WinVerifyTrust(
            hwnd: *mut c_void,
            pg_action_id: *mut WinGuid,
            p_wvt_data: *mut c_void,
        ) -> i32;
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptQueryObject(
            dw_object_type: u32,
            pv_object: *const c_void,
            dw_expected_content_type_flags: u32,
            dw_expected_format_type_flags: u32,
            dw_flags: u32,
            pdw_msg_and_cert_encoding_type: *mut u32,
            pdw_content_type: *mut u32,
            pdw_format_type: *mut u32,
            ph_cert_store: *mut *mut c_void,
            ph_msg: *mut *mut c_void,
            ppv_context: *mut *mut c_void,
        ) -> i32;
        fn CryptMsgGetParam(
            h_crypt_msg: *mut c_void,
            dw_param_type: u32,
            dw_index: u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
        fn CryptMsgClose(h_crypt_msg: *mut c_void) -> i32;
        fn CertFindCertificateInStore(
            h_cert_store: *mut c_void,
            dw_cert_encoding_type: u32,
            dw_find_flags: u32,
            dw_find_type: u32,
            pv_find_para: *const c_void,
            p_prev_cert_context: *const c_void,
        ) -> *const c_void;
        fn CertGetCertificateContextProperty(
            p_cert_context: *const c_void,
            dw_prop_id: u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
        fn CertOpenStore(
            lpsz_store_provider: *const c_void,
            dw_encoding_type: u32,
            h_crypt_prov: usize,
            dw_flags: u32,
            pv_para: *const c_void,
        ) -> *mut c_void;
        fn CertAddCertificateContextToStore(
            h_cert_store: *mut c_void,
            p_cert_context: *const c_void,
            dw_add_disposition: u32,
            pp_store_context: *mut *const c_void,
        ) -> i32;
        fn CertFreeCertificateContext(p_cert_context: *const c_void) -> i32;
        fn CertCloseStore(h_cert_store: *mut c_void, dw_flags: u32) -> i32;
    }

    fn setup_log(install_dir: &Path, msg: &str) {
        let logs_dir = install_dir.join("logs");
        let _ = fs::create_dir_all(&logs_dir);
        let log_path = logs_dir.join("setup.log");
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(log_path) {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = writeln!(f, "[{ts}] [setup] {msg}");
        }
    }

    /// Verify a signed catalog/binary with Windows Authenticode (`WinVerifyTrust`, offline-safe),
    /// extract its exact leaf signer certificate, and optionally install it into
    /// `LocalMachine\TrustedPublisher` if missing. Returns `(sha1_thumbprint_upper, newly_added)`.
    pub(crate) fn ensure_authenticode_signer_trusted(
        file_path: &Path,
        install_to_store: bool,
    ) -> Result<(String, bool), String> {
        const WINTRUST_ACTION_GENERIC_VERIFY_V2: WinGuid = WinGuid {
            data1: 0x00aa_c56b,
            data2: 0xcd44,
            data3: 0x11d0,
            data4: [0x8c, 0xc2, 0x00, 0xc0, 0x4f, 0xc2, 0x95, 0xee],
        };
        const WTD_UI_NONE: u32 = 2;
        const WTD_REVOKE_NONE: u32 = 0;
        const WTD_CHOICE_FILE: u32 = 1;
        const WTD_STATEACTION_VERIFY: u32 = 1;
        const WTD_STATEACTION_CLOSE: u32 = 2;
        const WTD_REVOCATION_CHECK_NONE: u32 = 0x0000_0010;
        const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x0000_1000;
        const X509_ASN_ENCODING: u32 = 0x0000_0001;
        const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
        const CERT_QUERY_OBJECT_FILE: u32 = 1;
        const CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED: u32 = 1 << 8;
        const CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED: u32 = 1 << 10;
        const CERT_QUERY_FORMAT_FLAG_BINARY: u32 = 1 << 1;
        const CMSG_SIGNER_INFO_PARAM: u32 = 6;
        const CERT_FIND_SUBJECT_CERT: u32 = 0x000B_0000;
        const CERT_FIND_EXISTING: u32 = 0x000D_0000;
        const CERT_SHA1_HASH_PROP_ID: u32 = 3;
        const CERT_STORE_PROV_SYSTEM_W: *const c_void = 10 as *const c_void;
        const CERT_SYSTEM_STORE_LOCAL_MACHINE: u32 = 0x0002_0000;
        const CERT_STORE_ADD_USE_EXISTING: u32 = 2;

        if !file_path.exists() {
            return Err(format!("signed file not found: {}", file_path.display()));
        }
        let path_w = wide(&file_path.to_string_lossy());
        unsafe {
            // 1. Fail-closed Authenticode verification (offline-safe, zero UI).
            let mut file_info = WinTrustFileInfo {
                cb_struct: std::mem::size_of::<WinTrustFileInfo>() as u32,
                pcwsz_file_path: path_w.as_ptr(),
                h_file: null_mut(),
                pg_known_subject: null_mut(),
            };
            let mut wtd = WinTrustData {
                cb_struct: std::mem::size_of::<WinTrustData>() as u32,
                p_policy_callback_data: null_mut(),
                p_sip_client_data: null_mut(),
                dw_ui_choice: WTD_UI_NONE,
                fdw_revocation_checks: WTD_REVOKE_NONE,
                dw_union_choice: WTD_CHOICE_FILE,
                p_file: &mut file_info,
                dw_state_action: WTD_STATEACTION_VERIFY,
                h_wvt_state_data: null_mut(),
                pwsz_url_reference: null_mut(),
                dw_prov_flags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
                dw_ui_context: 0,
                p_signature_settings: null_mut(),
            };
            let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
            let invalid_hwnd = (-1isize) as *mut c_void;
            let verify_rc = WinVerifyTrust(invalid_hwnd, &mut action, (&mut wtd as *mut WinTrustData).cast());
            wtd.dw_state_action = WTD_STATEACTION_CLOSE;
            let _ = WinVerifyTrust(invalid_hwnd, &mut action, (&mut wtd as *mut WinTrustData).cast());
            if verify_rc != 0 {
                return Err(format!(
                    "WinVerifyTrust failed rc=0x{:08X} for {}",
                    verify_rc as u32,
                    file_path.display()
                ));
            }

            // 2. Extract embedded/detached PKCS#7 certificate store & signer info.
            let mut encoding = 0u32;
            let mut content_type = 0u32;
            let mut format_type = 0u32;
            let mut h_store: *mut c_void = null_mut();
            let mut h_msg: *mut c_void = null_mut();
            let q_ok = CryptQueryObject(
                CERT_QUERY_OBJECT_FILE,
                path_w.as_ptr().cast(),
                CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED | CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                &mut encoding,
                &mut content_type,
                &mut format_type,
                &mut h_store,
                &mut h_msg,
                null_mut(),
            );
            if q_ok == 0 || h_store.is_null() || h_msg.is_null() {
                if !h_store.is_null() {
                    let _ = CertCloseStore(h_store, 0);
                }
                if !h_msg.is_null() {
                    let _ = CryptMsgClose(h_msg);
                }
                return Err(format!("CryptQueryObject failed for {}", file_path.display()));
            }

            let res = (|| -> Result<(String, bool), String> {
                let mut signer_len = 0u32;
                if CryptMsgGetParam(h_msg, CMSG_SIGNER_INFO_PARAM, 0, null_mut(), &mut signer_len) == 0
                    || (signer_len as usize) < std::mem::size_of::<CmsgSignerInfoPrefix>()
                {
                    return Err("CryptMsgGetParam(CMSG_SIGNER_INFO_PARAM) size query failed".into());
                }
                let mut signer_buf = vec![0u8; signer_len as usize];
                if CryptMsgGetParam(
                    h_msg,
                    CMSG_SIGNER_INFO_PARAM,
                    0,
                    signer_buf.as_mut_ptr().cast(),
                    &mut signer_len,
                ) == 0
                {
                    return Err("CryptMsgGetParam(CMSG_SIGNER_INFO_PARAM) read failed".into());
                }
                let prefix = &*(signer_buf.as_ptr() as *const CmsgSignerInfoPrefix);
                let mut cert_info: CertInfo = std::mem::zeroed();
                cert_info.issuer = prefix.issuer;
                cert_info.serial_number = prefix.serial_number;

                let signer_ctx = CertFindCertificateInStore(
                    h_store,
                    X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                    0,
                    CERT_FIND_SUBJECT_CERT,
                    (&cert_info as *const CertInfo).cast(),
                    null_mut(),
                );
                if signer_ctx.is_null() {
                    return Err("leaf signer certificate not found in PKCS#7 store".into());
                }

                let inner = (|| -> Result<(String, bool), String> {
                    let mut hash = [0u8; 20];
                    let mut hash_len = hash.len() as u32;
                    if CertGetCertificateContextProperty(
                        signer_ctx,
                        CERT_SHA1_HASH_PROP_ID,
                        hash.as_mut_ptr().cast(),
                        &mut hash_len,
                    ) == 0
                        || hash_len != 20
                    {
                        return Err("failed reading signer SHA-1 thumbprint".into());
                    }
                    let mut thumb = String::with_capacity(40);
                    for b in &hash {
                        let _ = std::fmt::Write::write_fmt(&mut thumb, format_args!("{b:02X}"));
                    }
                    if !install_to_store {
                        return Ok((thumb, false));
                    }

                    let store_name = wide("TrustedPublisher");
                    let tp_store = CertOpenStore(
                        CERT_STORE_PROV_SYSTEM_W,
                        0,
                        0,
                        CERT_SYSTEM_STORE_LOCAL_MACHINE,
                        store_name.as_ptr().cast(),
                    );
                    if tp_store.is_null() {
                        return Err("CertOpenStore(LocalMachine\\TrustedPublisher) failed".into());
                    }
                    let existing = CertFindCertificateInStore(
                        tp_store,
                        X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                        0,
                        CERT_FIND_EXISTING,
                        signer_ctx,
                        null_mut(),
                    );
                    let added = if !existing.is_null() {
                        let _ = CertFreeCertificateContext(existing);
                        false
                    } else {
                        let ok = CertAddCertificateContextToStore(
                            tp_store,
                            signer_ctx,
                            CERT_STORE_ADD_USE_EXISTING,
                            null_mut(),
                        );
                        if ok == 0 {
                            let _ = CertCloseStore(tp_store, 0);
                            return Err("CertAddCertificateContextToStore(TrustedPublisher) failed".into());
                        }
                        true
                    };
                    let _ = CertCloseStore(tp_store, 0);
                    Ok((thumb, added))
                })();

                let _ = CertFreeCertificateContext(signer_ctx);
                inner
            })();

            let _ = CertCloseStore(h_store, 0);
            let _ = CryptMsgClose(h_msg);
            res
        }
    }

    fn stage_mttvdd_driver(install_dir: &Path, vdd_dir: &Path) {
        let inf_path = vdd_dir.join("MttVDD.inf");
        if !inf_path.exists() {
            return;
        }
        // E-INST-03: MttVDD.cat is Authenticode-signed by SignPath Foundation (non-WHQL).
        // Trust its verified leaf signer in LocalMachine\TrustedPublisher BEFORE invoking
        // pnputil /add-driver so clean Windows machines never fail with 0xe0000242 or hang
        // on a hidden Windows Security publisher prompt during headless `vdd-ctl up`.
        let cat_path = vdd_dir.join("mttvdd.cat");
        let dll_path = vdd_dir.join("MttVDD.dll");
        let mut trusted_ok = false;
        for candidate in [&cat_path, &dll_path] {
            if candidate.exists() {
                match ensure_authenticode_signer_trusted(candidate, true) {
                    Ok((thumb, added)) => {
                        setup_log(
                            install_dir,
                            &format!(
                                "MttVDD TrustedPublisher ok file={} thumb={} added={}",
                                candidate.file_name().and_then(|n| n.to_str()).unwrap_or(""),
                                thumb,
                                added
                            ),
                        );
                        trusted_ok = true;
                        break;
                    }
                    Err(e) => {
                        setup_log(
                            install_dir,
                            &format!(
                                "MttVDD TrustedPublisher WARN file={}: {e}",
                                candidate.display()
                            ),
                        );
                    }
                }
            }
        }

        let inf_s = inf_path.to_string_lossy().to_string();
        let run_pnputil = || -> (bool, i32, String) {
            match silent_cmd("pnputil.exe").args(["/add-driver", &inf_s]).output() {
                Ok(out) => {
                    let code = out.status.code().unwrap_or(-1);
                    // 0 = added, 259 (ERROR_NO_MORE_ITEMS) = identical package already staged.
                    let ok = out.status.success() || code == 259;
                    let text = format!(
                        "{} {}",
                        String::from_utf8_lossy(&out.stdout).trim(),
                        String::from_utf8_lossy(&out.stderr).trim()
                    );
                    (ok, code, text.chars().take(240).collect())
                }
                Err(e) => (false, -1, e.to_string()),
            }
        };

        let (mut ok, mut code, mut msg) = run_pnputil();
        if !ok && !trusted_ok && dll_path.exists() {
            if let Ok((thumb, added)) = ensure_authenticode_signer_trusted(&dll_path, true) {
                setup_log(
                    install_dir,
                    &format!("MttVDD fallback DLL trust ok thumb={thumb} added={added} -> retrying pnputil"),
                );
                (ok, code, msg) = run_pnputil();
            }
        }
        setup_log(
            install_dir,
            &format!("pnputil /add-driver MttVDD.inf ok={ok} code={code} detail={msg}"),
        );
    }

    fn run_with_progress(
        program: &Path,
        args: &[&str],
        prog: Option<&ProgressWindow>,
        start_pct: usize,
        end_pct: usize,
        label_prefix: &str,
    ) -> bool {
        let Ok(mut child) = silent_cmd(&program.to_string_lossy()).args(args).spawn() else {
            return false;
        };
        let started = std::time::Instant::now();
        let max_wait = std::time::Duration::from_secs(300);
        let mut last_tick = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let code = status.code().unwrap_or(-1);
                    return status.success() || code == 3010;
                }
                Ok(None) => {
                    if started.elapsed() >= max_wait {
                        let _ = child.kill();
                        let _ = child.wait();
                        return false;
                    }
                    if let Some(p) = prog {
                        if last_tick.elapsed() >= std::time::Duration::from_millis(500) {
                            last_tick = std::time::Instant::now();
                            let secs = started.elapsed().as_secs();
                            let span = end_pct.saturating_sub(start_pct);
                            let step = ((secs as usize).min(45) * span) / 45;
                            p.update(
                                start_pct + step,
                                &format!("{label_prefix} ({secs}s)..."),
                            );
                        } else {
                            p.pump();
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(120));
                }
                Err(_) => return false,
            }
        }
    }

    /// Official Microsoft Edge WebView2 Runtime detection via EdgeUpdate Client GUID.
    fn is_webview2_installed() -> bool {
        const KEYS: &[&str] = &[
            r"HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
            r"HKLM\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
            r"HKCU\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ];
        for key in KEYS {
            if let Ok(out) = silent_cmd("reg.exe").args(["query", key, "/v", "pv"]).output() {
                if out.status.success() {
                    let txt = String::from_utf8_lossy(&out.stdout);
                    for line in txt.lines() {
                        if let Some((_, rhs)) = line.split_once("REG_SZ") {
                            let ver = rhs.trim();
                            if !ver.is_empty() && ver != "0.0.0.0" {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        false
    }

    /// Ensure mandatory Microsoft WebView2 Runtime is installed (auto-downloads via official Microsoft Bootstrapper if missing).
    fn ensure_webview2_runtime(
        install_dir: &Path,
        prog: Option<&ProgressWindow>,
    ) -> Result<(), String> {
        let redist_dir = install_dir.join("redist");
        let bootstrapper = redist_dir.join("MicrosoftEdgeWebview2Setup.exe");

        if is_webview2_installed() {
            let _ = fs::remove_dir_all(&redist_dir);
            return Ok(());
        }

        if let Some(p) = prog {
            p.update(79, "Đang tải và cài đặt Microsoft WebView2 Runtime (bắt buộc)...");
        }

        let _ran = if bootstrapper.exists() {
            run_with_progress(
                &bootstrapper,
                &["/silent", "/install"],
                prog,
                79,
                84,
                "Đang tải và cài đặt Microsoft WebView2 Runtime (bắt buộc)",
            )
        } else {
            false
        };

        let _ = fs::remove_dir_all(&redist_dir);

        // Treat as success whenever WebView2 Runtime is verified present in registry after running
        // the bootstrapper (which may return non-zero e.g. 0x80040901 if a newer version is already present).
        if is_webview2_installed() {
            Ok(())
        } else {
            Err(
                "Không thể tự động tải và cài đặt Microsoft WebView2 Runtime (bắt buộc để chạy ứng dụng).\n\n\
                 Vui lòng kiểm tra kết nối Internet và chạy lại trình cài đặt."
                    .to_string(),
            )
        }
    }

    /// Install offline WHQL-signed Nefarius ViGEmBus v1.22.0 kernel bus driver (x64) idempotently.
    fn install_vigembus_driver(install_dir: &Path) {
        if let Ok(out) = silent_cmd("sc.exe").args(["query", "ViGEmBus"]).output() {
            if out.status.success() {
                let txt = String::from_utf8_lossy(&out.stdout);
                if txt.contains("RUNNING") {
                    return;
                }
            }
        }
        let vigem_dir = install_dir.join("vigembus");
        let nefcon = vigem_dir.join("nefconw.exe");
        let inf = vigem_dir.join("ViGEmBus.inf");
        if !nefcon.exists() || !inf.exists() {
            return;
        }
        let nefcon_s = nefcon.to_string_lossy().to_string();
        let inf_s = inf.to_string_lossy().to_string();
        let _ = run_ok(
            &nefcon_s,
            &[
                "--remove-device-node",
                "--hardware-id",
                r"Nefarius\ViGEmBus\Gen1",
                "--class-guid",
                "4D36E97D-E325-11CE-BFC1-08002BE10318",
            ],
        );
        let _ = run_ok(
            &nefcon_s,
            &[
                "--create-device-node",
                "--hardware-id",
                r"Nefarius\ViGEmBus\Gen1",
                "--class-name",
                "System",
                "--class-guid",
                "4D36E97D-E325-11CE-BFC1-08002BE10318",
            ],
        );
        let _ = run_ok(&nefcon_s, &["--install-driver", "--inf-path", &inf_s]);
    }

    /// Automatically remove Nefarius ViGEmBus device node, service, and Driver Store package on iShine uninstall.
    fn uninstall_vigembus_driver(install_dir: &Path) {
        let vigem_dir = install_dir.join("vigembus");
        let nefcon = vigem_dir.join("nefconw.exe");
        let inf = vigem_dir.join("ViGEmBus.inf");
        if nefcon.exists() {
            let nefcon_s = nefcon.to_string_lossy().to_string();
            for hwid in [r"Nefarius\ViGEmBus\Gen1", r"Root\ViGEmBus"] {
                let _ = run_ok(
                    &nefcon_s,
                    &[
                        "--remove-device-node",
                        "--hardware-id",
                        hwid,
                        "--class-guid",
                        "4D36E97D-E325-11CE-BFC1-08002BE10318",
                    ],
                );
            }
            if inf.exists() {
                let inf_s = inf.to_string_lossy().to_string();
                let _ = run_ok(&nefcon_s, &["--uninstall-driver", "--inf-path", &inf_s]);
            }
        }
        // Purge any remaining vigembus.inf package from Windows Driver Store cleanly.
        if let Ok(out) = silent_cmd("pnputil.exe").args(["/enum-drivers"]).output() {
            let txt = String::from_utf8_lossy(&out.stdout);
            let mut current_oem: Option<String> = None;
            for line in txt.lines() {
                let trimmed = line.trim();
                if let Some((_, val)) = trimmed.split_once(':') {
                    let v = val.trim();
                    let lower_line = trimmed.to_ascii_lowercase();
                    if v.to_ascii_lowercase().starts_with("oem")
                        && v.to_ascii_lowercase().ends_with(".inf")
                    {
                        current_oem = Some(v.to_string());
                    } else if lower_line.contains("vigembus.inf") {
                        if let Some(ref oem) = current_oem {
                            let _ = run_ok(
                                "pnputil.exe",
                                &["/delete-driver", oem, "/uninstall", "/force"],
                            );
                        }
                    }
                } else if trimmed.is_empty() {
                    current_oem = None;
                }
            }
        }
        let _ = run_ok("sc.exe", &["stop", "ViGEmBus"]);
        let _ = run_ok("sc.exe", &["delete", "ViGEmBus"]);
    }

    fn create_shortcuts(app_name: &str, target_exe: &Path, work_dir: &Path) {
        let exe_s = target_exe.to_string_lossy().replace('\'', "''");
        let dir_s = work_dir.to_string_lossy().replace('\'', "''");
        let script = format!(
            "$ws = New-Object -ComObject WScript.Shell; \
             foreach ($p in @(\
               'C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\{app}.lnk',\
               \"$env:PUBLIC\\Desktop\\{app}.lnk\"\
             )) {{ \
               $s = $ws.CreateShortcut($p); \
               $s.TargetPath = '{exe}'; \
               $s.WorkingDirectory = '{dir}'; \
               $s.IconLocation = '{exe},0'; \
               $s.Save(); \
             }}",
            app = app_name,
            exe = exe_s,
            dir = dir_s
        );
        let _ = run_ok(
            "powershell.exe",
            &["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script],
        );
    }

    fn remove_shortcuts(app_name: &str) {
        let _ = fs::remove_file(format!(
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\{app_name}.lnk"
        ));
        if let Ok(pub_dir) = std::env::var("PUBLIC") {
            let _ = fs::remove_file(format!(r"{pub_dir}\Desktop\{app_name}.lnk"));
        }
    }

    fn write_uninstall_registry(kind: SetupKind, install_dir: &Path, total_bytes: u64) {
        let key = kind.uninstall_reg_key();
        let app = kind.app_name();
        let exe_path = install_dir.join(kind.main_exe_name());
        let uninst_cmd = format!("\"{}\\uninstall.exe\" --uninstall", install_dir.display());
        let kb = ((total_bytes / 1024).max(1024)).to_string();

        let disp_ver = APP_VERSION;
        let pairs: [(&str, &str, &str); 9] = [
            ("DisplayName", "REG_SZ", app),
            ("DisplayVersion", "REG_SZ", disp_ver),
            ("Publisher", "REG_SZ", "iRemote Project"),
            ("InstallLocation", "REG_SZ", &install_dir.to_string_lossy()),
            ("DisplayIcon", "REG_SZ", &exe_path.to_string_lossy()),
            ("UninstallString", "REG_SZ", &uninst_cmd),
            ("EstimatedSize", "REG_DWORD", &kb),
            ("NoModify", "REG_DWORD", "1"),
            ("NoRepair", "REG_DWORD", "1"),
        ];
        for (name, ty, val) in pairs {
            let _ = run_ok("reg.exe", &["add", key, "/v", name, "/t", ty, "/d", val, "/f"]);
        }
    }

    fn stop_service_and_wait(service_name: &str, timeout_ms: u64) {
        let _ = run_ok("sc.exe", &["stop", service_name]);
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_millis(timeout_ms) {
            let Ok(out) = silent_cmd("sc.exe").args(["queryex", service_name]).output() else {
                break;
            };
            if !out.status.success() {
                // Service does not exist
                return;
            }
            let txt = String::from_utf8_lossy(&out.stdout);
            if txt.contains("STOPPED") {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        // If service is stuck in STOP_PENDING/RUNNING after timeout, force-kill its exact PID.
        if let Ok(out) = silent_cmd("sc.exe").args(["queryex", service_name]).output() {
            let txt = String::from_utf8_lossy(&out.stdout);
            for line in txt.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("PID") {
                    if let Some((_, rhs)) = rest.split_once(':') {
                        if let Ok(pid) = rhs.trim().parse::<u32>() {
                            if pid > 4 {
                                let pid_s = pid.to_string();
                                let _ = run_ok("taskkill.exe", &["/F", "/T", "/PID", &pid_s]);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Force-terminate any process whose executable lives inside `install_dir` (except self PID)
    /// and any `msedgewebview2.exe` process holding this app's WebView2 user-data profile.
    fn kill_processes_in_dir_and_webview(kind: SetupKind, install_dir: &Path) {
        let self_pid = std::process::id();
        let dir_esc = normalize_path_cmp(install_dir).replace('\'', "''");
        let wv_tokens = match kind {
            SetupKind::Host => "@('com.iremote.ishine')",
            SetupKind::Client => "@('com.iremote.client')",
        };
        let ps_script = format!(
            "$selfPid = {self_pid}; \
             $dir = '{dir_esc}'; \
             $prefix = if ($dir.EndsWith('\\')) {{ $dir }} else {{ $dir + '\\' }}; \
             $wvTokens = {wv_tokens}; \
             $procs = Get-CimInstance Win32_Process -ErrorAction SilentlyContinue; \
             if (-not $procs) {{ $procs = Get-WmiObject Win32_Process -ErrorAction SilentlyContinue }}; \
             foreach ($p in $procs) {{ \
               if ($p.ProcessId -eq $selfPid -or $p.ProcessId -le 4) {{ continue }}; \
               $exe = if ($p.ExecutablePath) {{ $p.ExecutablePath.ToLowerInvariant() }} else {{ '' }}; \
               $cmd = if ($p.CommandLine) {{ $p.CommandLine.ToLowerInvariant() }} else {{ '' }}; \
               $matchDir = ($exe -ne '') -and ($exe.StartsWith($prefix) -or $exe -eq $dir); \
               $matchWv = $false; \
               if ($p.Name -ieq 'msedgewebview2.exe' -and $cmd -ne '') {{ \
                 foreach ($tok in $wvTokens) {{ if ($cmd.Contains($tok)) {{ $matchWv = $true; break }} }} \
               }}; \
               if ($matchDir -or $matchWv) {{ \
                 try {{ Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }} catch {{}}; \
                 & taskkill.exe /F /T /PID $p.ProcessId 2>$null | Out-Null; \
               }} \
             }}"
        );
        let _ = run_ok(
            "powershell.exe",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &ps_script,
            ],
        );
    }

    fn stop_running_processes(kind: SetupKind) {
        let install_dir = PathBuf::from(kind.install_dir());
        match kind {
            SetupKind::Host => {
                stop_service_and_wait("iShineEngine", 5000);
                stop_service_and_wait("iShineVddSync", 5000);
                for img in [
                    "iShine.exe",
                    "ishine-host.exe",
                    "sunshine.exe",
                    "sunshinesvc.exe",
                    "vdd-ctl.exe",
                    "nefconw.exe",
                ] {
                    let _ = run_ok("taskkill.exe", &["/F", "/T", "/IM", img]);
                }
            }
            SetupKind::Client => {
                for img in ["iRemote.exe", "iremote-core.exe"] {
                    let _ = run_ok("taskkill.exe", &["/F", "/T", "/IM", img]);
                }
            }
        }
        kill_processes_in_dir_and_webview(kind, &install_dir);
        std::thread::sleep(std::time::Duration::from_millis(650));
    }

    /// Schedule remaining locked files/directories (deepest first) for removal on next Windows boot.
    fn schedule_delete_on_reboot_recursive(dir: &Path) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Ok(meta) = fs::symlink_metadata(&p) {
                    if meta.is_dir() && !meta.file_type().is_symlink() {
                        schedule_delete_on_reboot_recursive(&p);
                    }
                }
                let pw = wide(&p.to_string_lossy());
                unsafe {
                    MoveFileExW(pw.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT);
                }
            }
        }
        let dw = wide(&dir.to_string_lossy());
        unsafe {
            MoveFileExW(dw.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT);
        }
    }

    /// Aggressively remove `install_dir` synchronously (clears attributes, restores Admin ACL,
    /// retries with forced process kill if locked). Returns `true` if completely removed now,
    /// or `false` if any kernel-locked file was scheduled for deletion on reboot.
    fn force_remove_install_dir(kind: SetupKind, install_dir: &Path) -> bool {
        if !install_dir.exists() {
            return true;
        }
        // Make sure this uninstaller process itself does not hold CWD inside `install_dir`.
        let _ = std::env::set_current_dir(std::env::temp_dir());

        let dir_s = install_dir.to_string_lossy().to_string();
        let dir_wild = format!("{dir_s}\\*");
        let _ = run_ok("attrib.exe", &["-R", "-H", "-S", "/S", "/D", &dir_wild]);
        let _ = run_ok("attrib.exe", &["-R", "-H", "-S", &dir_s]);
        let _ = run_ok(
            "icacls.exe",
            &[&dir_s, "/grant", "*S-1-5-32-544:(OI)(CI)F", "/T", "/C", "/Q"],
        );

        for attempt in 0..8 {
            clear_readonly_recursive(install_dir);
            let _ = fs::remove_dir_all(install_dir);
            if !install_dir.exists() {
                return true;
            }
            let rd_arg = format!("rd /s /q \"{dir_s}\"");
            let _ = run_ok("cmd.exe", &["/C", &rd_arg]);
            if !install_dir.exists() {
                return true;
            }
            if attempt == 1 || attempt == 4 {
                stop_running_processes(kind);
            }
            std::thread::sleep(std::time::Duration::from_millis(350));
        }

        if install_dir.exists() {
            schedule_delete_on_reboot_recursive(install_dir);
            false
        } else {
            true
        }
    }

    /// Remove stale engine/assets/redist binaries before extracting a clean install payload.
    fn clean_stale_install_files(kind: SetupKind, install_dir: &Path) {
        let redist_dir = install_dir.join("redist");
        if redist_dir.exists() {
            let _ = fs::remove_dir_all(&redist_dir);
        }
        let engine_dir = install_dir.join("engine");
        if !engine_dir.exists() {
            return;
        }
        match kind {
            SetupKind::Client => {
                let _ = fs::remove_dir_all(&engine_dir);
            }
            SetupKind::Host => {
                for sub in ["assets", "tools"] {
                    let p = engine_dir.join(sub);
                    if p.exists() {
                        let _ = fs::remove_dir_all(&p);
                    }
                }
                if let Ok(entries) = fs::read_dir(&engine_dir) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.is_file() {
                            let _ = fs::remove_file(&p);
                        }
                    }
                }
            }
        }
    }

    fn configure_host_system(install_dir: &Path) {

        let vdd_dir = install_dir.join("vdd");
        let config_dir = install_dir.join("engine").join("config");
        let ishine_host_exe = install_dir.join("engine").join("ishine-host.exe");
        let sunshine_exe = if ishine_host_exe.exists() {
            ishine_host_exe
        } else {
            install_dir.join("engine").join("sunshine.exe")
        };
        let host_exe = install_dir.join("iShine.exe");

        // 1. Point VDD Driver registry key to C:\Program Files\iShine\vdd
        let _ = run_ok(
            "reg.exe",
            &[
                "add",
                r"HKLM\SOFTWARE\MikeTheTech\VirtualDisplayDriver",
                "/v",
                "VDDPATH",
                "/t",
                "REG_SZ",
                "/d",
                &vdd_dir.to_string_lossy(),
                "/f",
            ],
        );

        // 2. Grant Builtin\Users (*S-1-5-32-545) Modify access ONLY on vdd\vdd_settings.xml (NOT MttVDD.inf/dll/cat),
        //    engine\config\, and logs\ so non-elevated iShine.exe saves settings & rotating logs with zero UAC popups
        //    while driver binaries remain protected under Program Files Administrators ACL.
        let logs_dir = install_dir.join("logs");
        for writable_dir in [&config_dir, &logs_dir] {
            let _ = fs::create_dir_all(writable_dir);
            let _ = run_ok(
                "icacls.exe",
                &[
                    &writable_dir.to_string_lossy(),
                    "/grant",
                    "*S-1-5-32-545:(OI)(CI)M",
                    "/T",
                    "/Q",
                ],
            );
        }
        let vdd_xml = vdd_dir.join("vdd_settings.xml");
        if vdd_xml.exists() {
            // Reset any broad legacy Users:M ACL on vdd\ itself so MttVDD.inf/dll/cat stay read-only to standard users.
            let _ = run_ok("icacls.exe", &[&vdd_dir.to_string_lossy(), "/reset", "/T", "/Q"]);
            let _ = run_ok(
                "icacls.exe",
                &[&vdd_xml.to_string_lossy(), "/grant", "*S-1-5-32-545:M", "/Q"],
            );
        }

        // 3. Trust verified SignPath signer in LocalMachine\TrustedPublisher, stage 64-bit MttVDD
        //    driver into Windows Driver Store (verifying pnputil exit code), and register the
        //    zero-RAM boot-time & on-demand LocalSystem PnP helper service `iShineVddSync` (`start= auto`,
        //    oneshot -> immediately STOPPED) so orphaned Root\MttVDD is detached before Lock Screen on
        //    reboot (E-HOST-04) and non-elevated iShine.exe can sync PnP with zero UAC popup.
        stage_mttvdd_driver(install_dir, &vdd_dir);
        let vdd_ctl = install_dir.join("engine").join("vdd-ctl.exe");
        if vdd_ctl.exists() {
            let vdd_svc_bin = format!("\"{}\" --service", vdd_ctl.display());
            if run_ok("sc.exe", &["qc", "iShineVddSync"]) {
                let _ = run_ok(
                    "sc.exe",
                    &[
                        "config",
                        "iShineVddSync",
                        "binPath=",
                        &vdd_svc_bin,
                        "start=",
                        "auto",
                        "DisplayName=",
                        "iShine Virtual Display Helper",
                    ],
                );
            } else {
                let _ = run_ok(
                    "sc.exe",
                    &[
                        "create",
                        "iShineVddSync",
                        "binPath=",
                        &vdd_svc_bin,
                        "start=",
                        "auto",
                        "DisplayName=",
                        "iShine Virtual Display Helper",
                    ],
                );
            }
            let _ = run_ok(
                "sc.exe",
                &[
                    "description",
                    "iShineVddSync",
                    "Boot-time & on-demand zero-RAM PnP virtual display sync helper for iShine",
                ],
            );
            // Allow Authenticated Users to start/query iShineVddSync cleanly with zero UAC prompt.
            let _ = run_ok(
                "sc.exe",
                &[
                    "sdset",
                    "iShineVddSync",
                    "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWRPLOCRRC;;;AU)",
                ],
            );
            let _ = run_ok(&vdd_ctl.to_string_lossy(), &["down"]);
        }

        // 3b. Install offline WHQL-signed ViGEmBus v1.22.0 kernel bus driver for remote gamepad emulation.
        install_vigembus_driver(install_dir);

        // 4. Prevent port 47989/47990 conflict with legacy standalone SunshineService if still installed.
        if run_ok("sc.exe", &["qc", "SunshineService"]) {
            let _ = run_ok("sc.exe", &["stop", "SunshineService"]);
            let _ = run_ok("sc.exe", &["config", "SunshineService", "start=", "demand"]);
        }

        // 5. Register native iShineEngine Windows Service as Manual (`start= demand`) with NO auto-restart
        //    backed directly by `engine\vdd-ctl.exe --engine-service` launching `engine\ishine-host.exe`.
        //    iShine.exe starts iShineEngine on demand when iShine opens and stops it cleanly on exit.
        if vdd_ctl.exists() {
            let bin_arg = format!("\"{}\" --engine-service", vdd_ctl.display());
            if run_ok("sc.exe", &["qc", "iShineEngine"]) {
                let _ = run_ok(
                    "sc.exe",
                    &[
                        "config",
                        "iShineEngine",
                        "binPath=",
                        &bin_arg,
                        "start=",
                        "demand",
                        "DisplayName=",
                        "iShine Engine Service",
                    ],
                );
            } else {
                let _ = run_ok(
                    "sc.exe",
                    &[
                        "create",
                        "iShineEngine",
                        "binPath=",
                        &bin_arg,
                        "start=",
                        "demand",
                        "DisplayName=",
                        "iShine Engine Service",
                    ],
                );
            }
            let svc_desc = format!("iShine Host Streaming Engine (v{APP_VERSION})");
            let _ = run_ok(
                "sc.exe",
                &[
                    "description",
                    "iShineEngine",
                    &svc_desc,
                ],
            );
            // Allow Authenticated Users to start/stop/query iShineEngine cleanly when iShine starts/stops.
            let _ = run_ok(
                "sc.exe",
                &[
                    "sdset",
                    "iShineEngine",
                    "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWRPWPLOCRRC;;;AU)",
                ],
            );
            // Explicitly clear Windows SCM crash-recovery actions so End Task never resurrects iShineEngine.
            let _ = run_ok(
                "sc.exe",
                &[
                    "failure",
                    "iShineEngine",
                    "reset=",
                    "0",
                    "actions=",
                    "",
                ],
            );
            let _ = run_ok("sc.exe", &["failureflag", "iShineEngine", "0"]);
            let _ = run_ok("sc.exe", &["stop", "iShineEngine"]);
        }

        // 6. Add Windows Firewall rules for iShine + bundled engine + Standalone LAN/Mesh discovery ports.
        for (rule_name, bin) in [("iShine", &host_exe), ("iShine Engine", &sunshine_exe)] {
            let _ = run_ok(
                "netsh.exe",
                &["advfirewall", "firewall", "delete", "rule", &format!("name={rule_name}")],
            );
            let prog = format!("program={}", bin.display());
            for proto in ["TCP", "UDP"] {
                let _ = run_ok(
                    "netsh.exe",
                    &[
                        "advfirewall",
                        "firewall",
                        "add",
                        "rule",
                        &format!("name={rule_name}"),
                        "dir=in",
                        "action=allow",
                        &format!("protocol={proto}"),
                        &prog,
                        "enable=yes",
                    ],
                );
            }
        }
        for (rule_name, proto, port) in [
            ("iShine Standalone TCP", "TCP", "47995"),
            ("iShine Discovery UDP", "UDP", "47996"),
        ] {
            let _ = run_ok(
                "netsh.exe",
                &["advfirewall", "firewall", "delete", "rule", &format!("name={rule_name}")],
            );
            let _ = run_ok(
                "netsh.exe",
                &[
                    "advfirewall",
                    "firewall",
                    "add",
                    "rule",
                    &format!("name={rule_name}"),
                    "dir=in",
                    "action=allow",
                    &format!("protocol={proto}"),
                    &format!("localport={port}"),
                    "remoteip=localsubnet,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,100.64.0.0/10,26.0.0.0/8",
                    "profile=any",
                    "enable=yes",
                ],
            );
        }

        // 7. iShineEngine stays stopped until iShine.exe is launched (respecting user autostart & End Task).
    }

    fn configure_client_system(install_dir: &Path) {
        let client_exe = install_dir.join("iRemote.exe");
        let core_exe = install_dir.join("engine").join("iremote-core.exe");
        // Create writable logs\ directory (<= 9 MB rotating debug logs) for non-elevated iRemote & iremote-core.
        let logs_dir = install_dir.join("logs");
        let _ = fs::create_dir_all(&logs_dir);
        let _ = run_ok(
            "icacls.exe",
            &[
                &logs_dir.to_string_lossy(),
                "/grant",
                "*S-1-5-32-545:(OI)(CI)M",
                "/T",
                "/Q",
            ],
        );
        // Clean legacy v1.1.2 rule & stale autostart entry (iRemote does not run in background).
        let _ = run_ok(
            "netsh.exe",
            &["advfirewall", "firewall", "delete", "rule", "name=iRemote Engine"],
        );
        let _ = run_ok(
            "reg.exe",
            &[
                "delete",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "iRemote",
                "/f",
            ],
        );
        for (rule_name, bin) in [("iRemote", &client_exe), ("iRemote Core", &core_exe)] {
            let _ = run_ok(
                "netsh.exe",
                &["advfirewall", "firewall", "delete", "rule", &format!("name={rule_name}")],
            );
            let prog = format!("program={}", bin.display());
            for proto in ["TCP", "UDP"] {
                let _ = run_ok(
                    "netsh.exe",
                    &[
                        "advfirewall",
                        "firewall",
                        "add",
                        "rule",
                        &format!("name={rule_name}"),
                        "dir=in",
                        "action=allow",
                        &format!("protocol={proto}"),
                        &prog,
                        "enable=yes",
                    ],
                );
            }
        }
    }

    fn cleanup_appdata_for_kind(kind: SetupKind) {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let dir = PathBuf::from(appdata).join("iRemote");
            if dir.exists() {
                let files: &[&str] = match kind {
                    SetupKind::Host => &[
                        "ishine_prefs.json",
                        "ishine_session.json",
                        "ishine_engine_creds.json",
                        "ishine_host_secret.txt",
                        "ishine_perm_pw.dat",
                        "ishine_device_id.txt",
                        "iremote-host.key",
                        "virtual_display.json",
                        "ihostr_prefs.json",
                        "ihostr_session.json",
                        "ihostr_engine_creds.json",
                    ],
                    SetupKind::Client => &[
                        "iremote_client_prefs.json",
                        "iremote_client_session.json",
                        "iremote_connection_history.json",
                        "iremote_account_devices_cache.json",
                        "iremote_known_mesh_peers.json",
                        "iremote-client.key",
                        "client_cert.pem",
                        "client_key.pem",
                        "client_uniqueid.txt",
                    ],
                };
                for f in files {
                    let _ = fs::remove_file(dir.join(f));
                }
                let other_installed = match kind {
                    SetupKind::Host => {
                        Path::new(SetupKind::Client.install_dir()).exists()
                            || dir.join("iremote_client_prefs.json").exists()
                            || dir.join("iremote_client_session.json").exists()
                    }
                    SetupKind::Client => {
                        Path::new(SetupKind::Host.install_dir()).exists()
                            || dir.join("ishine_prefs.json").exists()
                            || dir.join("ishine_session.json").exists()
                    }
                };
                if !other_installed {
                    let _ = fs::remove_file(dir.join("machine.uid"));
                    let logs_dir = dir.join("logs");
                    if logs_dir.exists() {
                        let _ = fs::remove_dir_all(&logs_dir);
                    }
                }
                // Remove %APPDATA%\iRemote if completely empty
                if let Ok(mut it) = fs::read_dir(&dir) {
                    if it.next().is_none() {
                        let _ = fs::remove_dir(&dir);
                    }
                }
            }
        }
        if matches!(kind, SetupKind::Client) {
            let clip_tmp = std::env::temp_dir().join("iRemoteClipboard");
            if clip_tmp.exists() {
                let _ = fs::remove_dir_all(&clip_tmp);
            }
        }
        // Clean Tauri WebView2 profile directories in %LOCALAPPDATA%
        if let Ok(local_appdata) = std::env::var("LOCALAPPDATA") {
            let wv_names: &[&str] = match kind {
                SetupKind::Host => &["com.iremote.ishine"],
                SetupKind::Client => &["com.iremote.client"],
            };
            for wv_name in wv_names {
                let wv_dir = PathBuf::from(&local_appdata).join(wv_name);
                if wv_dir.exists() {
                    let _ = fs::remove_dir_all(&wv_dir);
                }
            }
        }
    }

    /// If the uninstaller is running directly from inside `install_dir`, copy it to `%TEMP%`
    /// and re-launch from there so `install_dir\uninstall.exe` is unlocked and the entire
    /// installation folder can be deleted synchronously before reporting completion.
    fn maybe_relaunch_uninstaller_from_temp(kind: SetupKind, silent: bool) -> bool {
        let already_temp = std::env::args().any(|a| a.eq_ignore_ascii_case("--uninst-temp"));
        if already_temp {
            return false;
        }
        let Ok(current_exe) = std::env::current_exe() else {
            return false;
        };
        let install_dir = PathBuf::from(kind.install_dir());
        if !is_path_inside(&current_exe, &install_dir) {
            return false;
        }
        let temp_dir = std::env::temp_dir();
        let temp_exe = temp_dir.join(format!(
            "{}_uninstall_{}.exe",
            kind.app_name(),
            std::process::id()
        ));
        if fs::copy(&current_exe, &temp_exe).is_err() {
            return false;
        }
        let mut cmd = Command::new(&temp_exe);
        cmd.current_dir(&temp_dir)
            .arg("--uninstall")
            .arg("--uninst-temp");
        if silent {
            cmd.arg("--silent");
        }
        match cmd.spawn() {
            Ok(mut child) => {
                if silent {
                    let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(0);
                    std::process::exit(code);
                }
                true
            }
            Err(_) => {
                let _ = fs::remove_file(&temp_exe);
                false
            }
        }
    }

    fn do_uninstall(kind: SetupKind, silent: bool) {
        // Re-stage to %TEMP% first so install_dir\uninstall.exe is never locked during deletion.
        if maybe_relaunch_uninstaller_from_temp(kind, silent) {
            return;
        }

        let is_temp_copy = std::env::args().any(|a| a.eq_ignore_ascii_case("--uninst-temp"));
        let app = kind.app_name();
        let title = format!("Gỡ cài đặt {app} v{APP_VERSION}");
        let install_dir = PathBuf::from(kind.install_dir());

        // Move process CWD out of install_dir immediately.
        let _ = std::env::set_current_dir(std::env::temp_dir());

        if !silent
            && !msg_yes_no(
                &title,
                &format!(
                    "Bạn có chắc muốn gỡ cài đặt hoàn toàn {app} v{APP_VERSION} khỏi thư mục:\n{}\n\nTiếp tục gỡ cài đặt?",
                    install_dir.display()
                ),
            )
        {
            if is_temp_copy {
                if let Ok(self_exe) = std::env::current_exe() {
                    let del_cmd = format!(
                        "ping 127.0.0.1 -n 2 >nul & del /f /q \"{}\"",
                        self_exe.display()
                    );
                    let _ = silent_cmd("cmd.exe").args(["/C", &del_cmd]).spawn();
                }
            }
            return;
        }

        let prog = if silent {
            None
        } else {
            Some(ProgressWindow::open(&title, &format!("Đang ép đóng tất cả tiến trình {app}...")))
        };
        stop_running_processes(kind);

        if let Some(p) = &prog {
            p.update(30, "Đang hoàn tác driver, dịch vụ và tường lửa...");
        }
        match kind {
            SetupKind::Host => {
                // 1. Restore physical monitors if needed, remove Root\MttVDD node, and purge MttVDD.inf from Driver Store.
                let vdd_ctl = install_dir.join("engine").join("vdd-ctl.exe");
                if vdd_ctl.exists() {
                    let _ = run_ok(&vdd_ctl.to_string_lossy(), &["uninstall-driver"]);
                }
                // 1b. Automatically uninstall Nefarius ViGEmBus device node, service & Driver Store package.
                uninstall_vigembus_driver(&install_dir);
                // 2. Remove VDDPATH registry key if it points inside iShine / legacy iHostR.
                if let Ok(out) = silent_cmd("reg.exe")
                    .args([
                        "query",
                        r"HKLM\SOFTWARE\MikeTheTech\VirtualDisplayDriver",
                        "/v",
                        "VDDPATH",
                    ])
                    .output()
                {
                    let txt = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
                    if txt.contains("ishine") || txt.contains("ihostr") {
                        let _ = run_ok(
                            "reg.exe",
                            &["delete", r"HKLM\SOFTWARE\MikeTheTech\VirtualDisplayDriver", "/f"],
                        );
                    }
                }
                // 3. Delete Windows services & firewall rules.
                let _ = run_ok("sc.exe", &["delete", "iShineEngine"]);
                let _ = run_ok("sc.exe", &["delete", "iShineVddSync"]);
                for rule in [
                    "iShine",
                    "iShine Engine",
                    "iShine Standalone TCP",
                    "iShine Discovery UDP",
                ] {
                    let _ = run_ok(
                        "netsh.exe",
                        &["advfirewall", "firewall", "delete", "rule", &format!("name={rule}")],
                    );
                }
            }
            SetupKind::Client => {
                for rule in ["iRemote", "iRemote Core", "iRemote Engine"] {
                    let _ = run_ok(
                        "netsh.exe",
                        &["advfirewall", "firewall", "delete", "rule", &format!("name={rule}")],
                    );
                }
            }
        }

        if let Some(p) = &prog {
            p.update(60, "Đang xóa lối tắt, cấu hình và mục đăng ký hệ thống...");
        }
        remove_shortcuts(app);
        // Re-ensure no lingering app/WebView2 process holds profile or install folder locks.
        stop_running_processes(kind);
        cleanup_appdata_for_kind(kind);
        let _ = run_ok(
            "reg.exe",
            &[
                "delete",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                app,
                "/f",
            ],
        );
        let _ = run_ok("reg.exe", &["delete", kind.uninstall_reg_key(), "/f"]);

        if let Some(p) = &prog {
            p.update(82, "Đang ép xóa sạch thư mục cài đặt...");
        }
        let fully_deleted = force_remove_install_dir(kind, &install_dir);

        if let Some(p) = &prog {
            p.update(100, "Hoàn tất gỡ cài đặt!");
        }
        drop(prog);
        if !silent {
            if fully_deleted {
                msg_info(
                    &title,
                    &format!(
                        "Đã gỡ cài đặt và xóa sạch thư mục:\n{}",
                        install_dir.display()
                    ),
                );
            } else {
                msg_info(
                    &title,
                    &format!(
                        "Đã gỡ cài đặt {app}. Một số tệp driver đang được Windows giữ khóa sẽ tự động xóa sạch ngay sau khi khởi động lại máy."
                    ),
                );
            }
        }
        // Clean up temporary copy in %TEMP% (or fallback self-delete if temp staging failed).
        if is_temp_copy {
            if let Ok(self_exe) = std::env::current_exe() {
                let del_cmd = format!(
                    "for /L %i in (1,1,10) do (del /f /q \"{f}\" 2>nul & if not exist \"{f}\" exit /b 0 & ping 127.0.0.1 -n 2 >nul)",
                    f = self_exe.display()
                );
                let _ = silent_cmd("cmd.exe").args(["/C", &del_cmd]).spawn();
            }
        } else if !fully_deleted {
            let rd_cmd = format!(
                "for /L %i in (1,1,15) do (rd /s /q \"{dir}\" 2>nul & if not exist \"{dir}\" exit /b 0 & ping 127.0.0.1 -n 2 >nul)",
                dir = install_dir.display()
            );
            let _ = silent_cmd("cmd.exe").args(["/C", &rd_cmd]).spawn();
        }
    }

    pub fn run_setup(kind: SetupKind) {
        let args: Vec<String> = std::env::args().collect();
        let silent = args
            .iter()
            .any(|a| a.eq_ignore_ascii_case("--silent") || a.eq_ignore_ascii_case("/S"));

        if std::env::consts::ARCH != "x86_64" {
            if !silent {
                msg_error(
                    "Không tương thích",
                    "Bộ cài đặt này chỉ hỗ trợ Windows 64-bit (x64).",
                );
            }
            std::process::exit(1);
        }

        let install_dir = PathBuf::from(kind.install_dir());
        let current_exe_opt = std::env::current_exe().ok();
        if let Some(ref cur) = current_exe_opt {
            if should_run_as_uninstaller(&args, cur, &install_dir) {
                do_uninstall(kind, silent);
                return;
            }
        } else if args
            .iter()
            .any(|a| a.eq_ignore_ascii_case("--uninstall") || a.eq_ignore_ascii_case("/uninstall"))
        {
            do_uninstall(kind, silent);
            return;
        }

        let app = kind.app_name();
        let title = format!("Cài đặt {app} v{APP_VERSION}");

        if !silent {
            let intro = format!("Bạn có muốn bắt đầu cài đặt {app} v{APP_VERSION} không?");

            if !msg_yes_no(&title, &intro) {
                return;
            }
        }

        let current_exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                if !silent {
                    msg_error(&title, &format!("Không thể xác định tệp cài đặt: {e}"));
                }
                std::process::exit(1);
            }
        };

        let prog = if silent {
            None
        } else {
            Some(ProgressWindow::open(&title, &format!("Đang chuẩn bị cài đặt {app}...")))
        };
        stop_running_processes(kind);

        let existed_before = install_dir.exists();
        clean_stale_install_files(kind, &install_dir);
        if let Some(p) = &prog {
            p.update(15, &format!("Đang cài đặt {app}..."));
        }
        let preserve: &[&str] = match kind {
            SetupKind::Host => &[
                "engine/config/sunshine_state.json",
                "engine/config/sunshine.conf",
                "engine/config/vdd_policy.json",
                "vdd/vdd_settings.xml",
            ],
            SetupKind::Client => &[],
        };

        let (trailer, total_bytes) = match extract_payload(
            &current_exe,
            &install_dir,
            preserve,
            |done, total, _name| {
                if let Some(p) = &prog {
                    if total > 0 {
                        let pct = 15 + ((done as usize * 60) / total as usize);
                        if done == total || done % 4 == 0 {
                            p.update(pct, &format!("Đang giải nén ({done}/{total} tệp)..."));
                        }
                    }
                }
            },
        ) {
            Ok(res) => res,
            Err(e) => {
                if !existed_before {
                    let _ = fs::remove_dir_all(&install_dir);
                }
                drop(prog);
                if !silent {
                    msg_error(
                        &title,
                        &format!("Giải nén thất bại:\n{e}\n\nHãy đảm bảo đóng hết ứng dụng cũ và thử lại."),
                    );
                }
                std::process::exit(1);
            }
        };

        // Write lightweight uninstaller (~400 KB stub only, without compressed archive payload).
        if let Some(p) = &prog {
            p.update(78, "Đang tạo trình gỡ cài đặt...");
        }
        if let Ok(src) = File::open(&current_exe) {
            let uninst_path = install_dir.join("uninstall.exe");
            if let Ok(mut dst) = File::create(&uninst_path) {
                let mut stub_reader = src.take(trailer.payload_offset);
                let _ = io::copy(&mut stub_reader, &mut dst);
            }
        }

        // Mandatory WebView2 Runtime check & automatic install if missing on clean Windows 10 systems.
        if let Err(err_msg) = ensure_webview2_runtime(&install_dir, prog.as_ref()) {
            if !existed_before {
                let _ = fs::remove_dir_all(&install_dir);
            }
            drop(prog);
            if !silent {
                msg_error(&title, &err_msg);
            }
            std::process::exit(1);
        }

        // System configuration (Driver/Service/Firewall).
        if let Some(p) = &prog {
            p.update(86, "Đang hoàn tất cấu hình...");
        }
        match kind {
            SetupKind::Host => configure_host_system(&install_dir),
            SetupKind::Client => configure_client_system(&install_dir),
        }

        // Shortcuts & Add/Remove Programs.
        if let Some(p) = &prog {
            p.update(94, "Đang tạo lối tắt...");
        }
        let main_exe = install_dir.join(kind.main_exe_name());
        create_shortcuts(app, &main_exe, &install_dir);
        write_uninstall_registry(kind, &install_dir, total_bytes);
        if let Some(p) = &prog {
            p.update(100, "Hoàn tất!");
        }
        drop(prog);

        if silent {
            return;
        }

        let done_text = format!("Cài đặt {app} v{APP_VERSION} thành công.\n\nKhởi chạy {app} ngay bây giờ?");

        if msg_yes_no(&title, &done_text) {
            // Launch via explorer.exe to cleanly de-elevate back to the interactive user session.
            let _ = Command::new("explorer.exe").arg(&main_exe).spawn();
        }
    }
}

#[cfg(target_os = "windows")]
pub use win::run_setup;

#[cfg(not(target_os = "windows"))]
pub fn run_setup(_kind: SetupKind) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_and_extract_roundtrip_preserves_files_and_existing_configs() {
        let base = std::env::temp_dir().join(format!("irpk-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(src.join("engine/config")).unwrap();
        fs::create_dir_all(src.join("vdd")).unwrap();
        fs::write(src.join("iShine.exe"), b"FAKE_EXE_BYTES").unwrap();
        fs::write(src.join("engine/config/sunshine.conf"), b"default=1").unwrap();
        fs::write(src.join("vdd/MttVDD.dll"), b"FAKE_DLL_BYTES_12345").unwrap();

        let stub = base.join("stub.exe");
        fs::write(&stub, b"MZ_STUB_HEADER_PADDING").unwrap();
        let out_setup = base.join("setup.exe");

        let (count, _total) = pack_installer(&stub, &src, &out_setup).unwrap();
        assert_eq!(count, 3);

        // Pre-populate an existing sunshine.conf to verify upgrade preservation.
        fs::create_dir_all(dst.join("engine/config")).unwrap();
        fs::write(dst.join("engine/config/sunshine.conf"), b"custom=99").unwrap();

        let (trailer, _) = extract_payload(
            &out_setup,
            &dst,
            &["engine/config/sunshine.conf"],
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(trailer.payload_offset, b"MZ_STUB_HEADER_PADDING".len() as u64);
        assert_eq!(fs::read(dst.join("iShine.exe")).unwrap(), b"FAKE_EXE_BYTES");
        assert_eq!(
            fs::read(dst.join("vdd/MttVDD.dll")).unwrap(),
            b"FAKE_DLL_BYTES_12345"
        );
        assert_eq!(
            fs::read(dst.join("engine/config/sunshine.conf")).unwrap(),
            b"custom=99"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn detects_uninstaller_by_filename_flag_or_payloadless_install_dir() {
        let base = std::env::temp_dir().join(format!("irpk-uninst-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let install_dir = base.join("iShine");
        fs::create_dir_all(&install_dir).unwrap();

        let stub_uninst = install_dir.join("uninstall.exe");
        fs::write(&stub_uninst, b"MZ_STUB_ONLY_NO_PAYLOAD").unwrap();

        // Double-clicking uninstall.exe directly with NO args must trigger uninstall mode.
        assert!(should_run_as_uninstaller(
            &[stub_uninst.to_string_lossy().into_owned()],
            &stub_uninst,
            &install_dir
        ));
        // Explicit --uninstall flag always triggers uninstall mode.
        let setup_elsewhere = base.join("iShine-Setup.exe");
        fs::write(&setup_elsewhere, b"MZ_STUB_ONLY").unwrap();
        assert!(should_run_as_uninstaller(
            &[setup_elsewhere.to_string_lossy().into_owned(), "--uninstall".into()],
            &setup_elsewhere,
            &install_dir
        ));
        // Regular installer outside install_dir without --uninstall must NOT trigger uninstall.
        assert!(!should_run_as_uninstaller(
            &[setup_elsewhere.to_string_lossy().into_owned()],
            &setup_elsewhere,
            &install_dir
        ));

        // clear_readonly_recursive clears Read-Only attribute so folder deletes cleanly.
        let ro_file = install_dir.join("locked.txt");
        fs::write(&ro_file, b"ro").unwrap();
        let mut perms = fs::metadata(&ro_file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&ro_file, perms).unwrap();
        clear_readonly_recursive(&install_dir);
        assert!(!fs::metadata(&ro_file).unwrap().permissions().readonly());

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn verifies_mttvdd_catalog_signer_and_rejects_unsigned_file() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .expect("repo root");
        let cat = repo_root.join(r"vendor\vdd\VirtualDisplayDriver\mttvdd.cat");
        let dll = repo_root.join(r"vendor\vdd\VirtualDisplayDriver\MttVDD.dll");
        if cat.exists() {
            let (thumb, added) = win::ensure_authenticode_signer_trusted(&cat, false)
                .expect("mttvdd.cat must pass WinVerifyTrust and yield SignPath thumbprint");
            assert_eq!(thumb, "3CF8CF26D8BA266C3A483AB7D26D4A818E317D76");
            assert!(!added);
        }
        if dll.exists() {
            let (thumb, added) = win::ensure_authenticode_signer_trusted(&dll, false)
                .expect("MttVDD.dll must pass WinVerifyTrust and yield SignPath thumbprint");
            assert_eq!(thumb, "3CF8CF26D8BA266C3A483AB7D26D4A818E317D76");
            assert!(!added);
        }

        // Fail-closed: an unsigned file must be rejected.
        let tmp = std::env::temp_dir().join(format!("irpk-unsigned-{}.cat", std::process::id()));
        fs::write(&tmp, b"NOT_A_VALID_SIGNED_CATALOG").unwrap();
        let err = win::ensure_authenticode_signer_trusted(&tmp, false);
        let _ = fs::remove_file(&tmp);
        assert!(err.is_err(), "unsigned file must fail Authenticode verification");
    }
}
