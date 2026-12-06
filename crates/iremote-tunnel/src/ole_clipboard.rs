//! Windows OLE Virtual File Clipboard (`CFSTR_FILEDESCRIPTORW` + `CFSTR_FILECONTENTS` + `IStream`).
//!
//! Enables true RDP-style **pull-on-paste** file/folder transfer:
//! - On remote `Ctrl+C`, only lightweight metadata is placed onto the local clipboard (0 bytes transferred, 0 temp files).
//! - Only when the user manually pastes (`Ctrl+V` / Right-Click -> Paste) into any folder does Windows Explorer
//!   invoke `IDataObject::GetData(CFSTR_FILECONTENTS)` and stream bytes via `IStream::Read` directly into the
//!   chosen destination path.
//! - Cancelling from either our UI or Windows Explorer's native Paste dialog immediately returns `E_ABORT`,
//!   causing Explorer to abort cleanly and delete any partial file at the destination.

#![cfg(target_os = "windows")]

use anyhow::{anyhow, Result};
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{offset_of, size_of, ManuallyDrop};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tracing::{info, warn};
use windows::core::{implement, w, Error, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    GlobalFree, DATA_S_SAMEFORMATETC, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED, E_ABORT,
    E_INVALIDARG, E_NOTIMPL, E_POINTER, FILETIME, HGLOBAL, HWND, LPARAM, LRESULT,
    OLE_E_ADVISENOTSUPPORTED, S_FALSE, S_OK, WPARAM,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::{
    CoTaskMemAlloc, IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA,
    ISequentialStream_Impl, IStream, IStream_Impl, DATADIR_GET, DVASPECT_CONTENT, FORMATETC,
    LOCKTYPE, STATFLAG, STATFLAG_NONAME, STATSTG, STGC, STGMEDIUM, STGMEDIUM_0, STGM_READ,
    STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET, TYMED_HGLOBAL,
    TYMED_ISTREAM,
};
use windows::Win32::System::DataExchange::{
    GetClipboardFormatNameW, GetClipboardSequenceNumber, RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GHND};
use windows::Win32::System::Ole::{
    OleInitialize, OleIsCurrentClipboard, OleSetClipboard, OleUninitialize, ReleaseStgMedium,
    DROPEFFECT_COPY,
};
use windows::Win32::UI::Shell::{
    SHCreateStdEnumFmtEtc, FD_ATTRIBUTES, FD_FILESIZE, FD_PROGRESSUI, FD_WRITESTIME,
    FILEDESCRIPTORW, FILEGROUPDESCRIPTORW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PeekMessageW, PostMessageW,
    RegisterClassW, TranslateMessage, HWND_MESSAGE, MSG, PM_REMOVE, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_APP, WNDCLASSW,
};

const WM_IR_PUBLISH_OFFER: u32 = WM_APP + 101;
const WM_IR_CLEAR_CLIPBOARD: u32 = WM_APP + 102;

#[derive(Debug, Clone)]
pub struct VirtualFileEntry {
    pub index: u32,
    pub rel_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_filetime: u64,
}

pub enum PullChunk {
    Data(Vec<u8>),
    Eof,
    Aborted,
}

pub struct PullStreamHandle {
    pub rx: Receiver<PullChunk>,
    pub cancelled: Arc<AtomicBool>,
    pub on_explorer_cancel: Arc<dyn Fn() + Send + Sync>,
}

pub type PullOpener = Arc<dyn Fn(u64, u32) -> Result<PullStreamHandle> + Send + Sync>;
pub type OfferCancelledCheck = Arc<dyn Fn(u64) -> bool + Send + Sync>;

pub struct VirtualOfferRequest {
    pub offer_id: u64,
    pub entries: Vec<VirtualFileEntry>,
    pub pull_opener: PullOpener,
    pub is_cancelled: OfferCancelledCheck,
}

#[derive(Clone, Copy)]
struct ClipboardFormats {
    file_descriptor_w: u16,
    file_contents: u16,
    preferred_drop_effect: u16,
    performed_drop_effect: u16,
    logical_performed_drop_effect: u16,
}

fn get_formats() -> ClipboardFormats {
    static FORMATS: OnceLock<ClipboardFormats> = OnceLock::new();
    *FORMATS.get_or_init(|| unsafe {
        ClipboardFormats {
            file_descriptor_w: RegisterClipboardFormatW(w!("FileGroupDescriptorW")) as u16,
            file_contents: RegisterClipboardFormatW(w!("FileContents")) as u16,
            preferred_drop_effect: RegisterClipboardFormatW(w!("Preferred DropEffect")) as u16,
            performed_drop_effect: RegisterClipboardFormatW(w!("Performed DropEffect")) as u16,
            logical_performed_drop_effect: RegisterClipboardFormatW(w!(
                "Logical Performed DropEffect"
            )) as u16,
        }
    })
}

struct StreamInner {
    pos: u64,
    handle: Option<PullStreamHandle>,
    buf: Vec<u8>,
    buf_off: usize,
    eof: bool,
    aborted: bool,
}

#[implement(IStream)]
struct RemoteFileStream {
    offer_id: u64,
    entry_index: u32,
    file_size: u64,
    display_name: String,
    pull_opener: PullOpener,
    is_cancelled: OfferCancelledCheck,
    inner: Mutex<StreamInner>,
}

impl Drop for RemoteFileStream {
    fn drop(&mut self) {
        if let Ok(guard) = self.inner.lock() {
            if let Some(ref handle) = guard.handle {
                // If Explorer closed the stream before EOF (e.g. user clicked Cancel on Explorer's Paste dialog),
                // propagate immediate cancel to both local task and remote sender.
                if !guard.eof && guard.pos < self.file_size && !guard.aborted {
                    handle.cancelled.store(true, Ordering::Release);
                    (handle.on_explorer_cancel)();
                }
            }
        }
    }
}

impl ISequentialStream_Impl for RemoteFileStream_Impl {
    fn Read(&self, pv: *mut c_void, cb: u32, pcbread: *mut u32) -> HRESULT {
        if pv.is_null() {
            return E_POINTER;
        }
        if !pcbread.is_null() {
            unsafe { *pcbread = 0 };
        }
        if cb == 0 {
            return S_OK;
        }
        let mut st = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => return E_ABORT,
        };
        if (self.is_cancelled)(self.offer_id) {
            st.aborted = true;
            return E_ABORT;
        }
        if st.aborted {
            return E_ABORT;
        }
        if self.file_size == 0 || st.eof || st.pos >= self.file_size {
            st.eof = true;
            return S_FALSE;
        }

        // Open network pull stream lazily ONLY when Explorer actually reads file bytes!
        // Reject non-zero starting offset so stream byte 0 is never silently shifted.
        if st.handle.is_none() {
            if st.pos != 0 {
                return E_NOTIMPL;
            }
            match (self.pull_opener)(self.offer_id, self.entry_index) {
                Ok(h) => st.handle = Some(h),
                Err(err) => {
                    warn!(
                        "ole_clipboard pull opener failed offer={} idx={}: {err:#}",
                        self.offer_id, self.entry_index
                    );
                    st.aborted = true;
                    return E_ABORT;
                }
            }
        }

        let dst = unsafe { std::slice::from_raw_parts_mut(pv as *mut u8, cb as usize) };
        let mut written: usize = 0;

        // First drain any leftover buffered bytes from the previous chunk.
        if st.buf_off < st.buf.len() {
            let avail = st.buf.len() - st.buf_off;
            let rem_file = self.file_size.saturating_sub(st.pos) as usize;
            let take = avail.min(dst.len()).min(rem_file);
            dst[..take].copy_from_slice(&st.buf[st.buf_off..st.buf_off + take]);
            st.buf_off += take;
            written += take;
            st.pos += take as u64;
            if st.buf_off >= st.buf.len() {
                st.buf.clear();
                st.buf_off = 0;
            }
        }

        let stall_deadline = Instant::now() + Duration::from_secs(60);
        while written < dst.len() && st.pos < self.file_size {
            if (self.is_cancelled)(self.offer_id) {
                st.aborted = true;
                return E_ABORT;
            }
            let recv_res = {
                let Some(ref handle) = st.handle else {
                    st.aborted = true;
                    return E_ABORT;
                };
                if handle.cancelled.load(Ordering::Acquire) {
                    st.aborted = true;
                    return E_ABORT;
                }
                handle.rx.recv_timeout(Duration::from_millis(50))
            };

            match recv_res {
                Ok(PullChunk::Data(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    let rem_file = self.file_size.saturating_sub(st.pos) as usize;
                    let need = (dst.len() - written).min(rem_file);
                    let take = chunk.len().min(need);
                    dst[written..written + take].copy_from_slice(&chunk[..take]);
                    written += take;
                    st.pos += take as u64;
                    if take < chunk.len() && st.pos < self.file_size {
                        st.buf = chunk;
                        st.buf_off = take;
                    }
                }
                Ok(PullChunk::Eof) => {
                    st.eof = true;
                    break;
                }
                Ok(PullChunk::Aborted) => {
                    st.aborted = true;
                    return E_ABORT;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if written > 0 {
                        break;
                    }
                    // Drop inner mutex BEFORE pumping STA clipboard commands so re-entrant COM
                    // messages from OleSetClipboard can never deadlock on self.inner.
                    drop(st);
                    pump_sta_commands_nonblocking();
                    st = match self.inner.lock() {
                        Ok(g) => g,
                        Err(_) => return E_ABORT,
                    };
                    if st.aborted {
                        return E_ABORT;
                    }
                    if st.eof || st.pos >= self.file_size {
                        st.eof = true;
                        break;
                    }
                    if Instant::now() > stall_deadline {
                        warn!(
                            "ole_clipboard stream read timed out offer={} idx={}",
                            self.offer_id, self.entry_index
                        );
                        st.aborted = true;
                        return E_ABORT;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    if st.pos >= self.file_size {
                        st.eof = true;
                        break;
                    }
                    st.aborted = true;
                    return E_ABORT;
                }
            }
        }

        if st.pos >= self.file_size {
            st.eof = true;
        }
        if !pcbread.is_null() {
            unsafe { *pcbread = written as u32 };
        }
        // Per COM ISequentialStream::Read contract: return S_OK whenever > 0 bytes were read,
        // and S_FALSE only at true EOF (0 bytes read) so Explorer never truncates partial reads.
        if written > 0 {
            S_OK
        } else {
            S_FALSE
        }
    }

    fn Write(&self, _pv: *const c_void, _cb: u32, _pcbwritten: *mut u32) -> HRESULT {
        E_NOTIMPL
    }
}

impl IStream_Impl for RemoteFileStream_Impl {
    fn Seek(
        &self,
        dlibmove: i64,
        dworigin: STREAM_SEEK,
        plibnewposition: *mut u64,
    ) -> windows_core::Result<()> {
        let mut st = self
            .inner
            .lock()
            .map_err(|_| Error::from_hresult(E_ABORT))?;
        let base: i128 = if dworigin == STREAM_SEEK_SET {
            0
        } else if dworigin == STREAM_SEEK_CUR {
            st.pos as i128
        } else if dworigin == STREAM_SEEK_END {
            self.file_size as i128
        } else {
            return Err(Error::from_hresult(E_INVALIDARG));
        };
        let target = base + (dlibmove as i128);
        if target < 0 || target > (u64::MAX as i128) {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        let target_u64 = target as u64;
        // Before first Read(), allow Explorer size probes (SEEK_END -> SEEK_SET(0)) only.
        if (st.handle.is_none() && (target_u64 == 0 || target_u64 == self.file_size))
            || target_u64 == st.pos
        {
            st.pos = target_u64;
            if !plibnewposition.is_null() {
                unsafe { *plibnewposition = st.pos };
            }
            return Ok(());
        }
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn SetSize(&self, _libnewsize: u64) -> windows_core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn CopyTo(
        &self,
        _pstm: windows_core::Ref<IStream>,
        _cb: u64,
        _pcbread: *mut u64,
        _pcbwritten: *mut u64,
    ) -> windows_core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn Commit(&self, _grfcommitflags: &STGC) -> windows_core::Result<()> {
        Ok(())
    }

    fn Revert(&self) -> windows_core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn LockRegion(
        &self,
        _liboffset: u64,
        _cb: u64,
        _dwlocktype: &LOCKTYPE,
    ) -> windows_core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn UnlockRegion(&self, _liboffset: u64, _cb: u64, _dwlocktype: u32) -> windows_core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn Stat(&self, pstatstg: *mut STATSTG, grfstatflag: &STATFLAG) -> windows_core::Result<()> {
        if pstatstg.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        unsafe {
            let mut stat: STATSTG = std::mem::zeroed();
            stat.r#type = STGTY_STREAM.0 as u32;
            stat.cbSize = self.file_size;
            stat.grfMode = STGM_READ;
            if (grfstatflag.0 & STATFLAG_NONAME.0) == 0 {
                let wide: Vec<u16> = self
                    .display_name
                    .encode_utf16()
                    .chain(Some(0))
                    .collect();
                let mem = CoTaskMemAlloc(wide.len() * size_of::<u16>()) as *mut u16;
                if !mem.is_null() {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), mem, wide.len());
                    stat.pwcsName = PWSTR(mem);
                }
            }
            *pstatstg = stat;
        }
        Ok(())
    }

    fn Clone(&self) -> windows_core::Result<IStream> {
        Err(Error::from_hresult(E_NOTIMPL))
    }
}

#[implement(IDataObject)]
struct VirtualFileDataObject {
    offer_id: u64,
    entries: Vec<VirtualFileEntry>,
    pull_opener: PullOpener,
    is_cancelled: OfferCancelledCheck,
    formats: ClipboardFormats,
}

impl VirtualFileDataObject {
    fn build_descriptor_hglobal(&self) -> windows_core::Result<HGLOBAL> {
        let header_off = offset_of!(FILEGROUPDESCRIPTORW, fgd);
        let total_bytes = header_off + self.entries.len() * size_of::<FILEDESCRIPTORW>();
        unsafe {
            let hmem = GlobalAlloc(GHND, total_bytes)?;
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err(Error::from_hresult(E_ABORT));
            }
            let count = self.entries.len() as u32;
            std::ptr::copy_nonoverlapping((&count as *const u32) as *const u8, ptr, size_of::<u32>());

            let fgd_ptr = ptr.add(header_off) as *mut FILEDESCRIPTORW;
            for (i, entry) in self.entries.iter().enumerate() {
                let mut fd: FILEDESCRIPTORW = std::mem::zeroed();
                let mut flags = (FD_ATTRIBUTES.0 | FD_PROGRESSUI.0) as u32;
                if !entry.is_dir {
                    flags |= FD_FILESIZE.0 as u32;
                }
                if entry.modified_filetime > 0 {
                    flags |= FD_WRITESTIME.0 as u32;
                    fd.ftLastWriteTime = FILETIME {
                        dwLowDateTime: (entry.modified_filetime & 0xFFFF_FFFF) as u32,
                        dwHighDateTime: (entry.modified_filetime >> 32) as u32,
                    };
                }
                fd.dwFlags = flags;
                fd.dwFileAttributes = if entry.is_dir {
                    FILE_ATTRIBUTE_DIRECTORY.0
                } else {
                    FILE_ATTRIBUTE_NORMAL.0
                };
                if !entry.is_dir {
                    fd.nFileSizeHigh = (entry.size >> 32) as u32;
                    fd.nFileSizeLow = (entry.size & 0xFFFF_FFFF) as u32;
                }

                let win_rel = entry.rel_path.replace('/', "\\");
                let mut name_buf = [0u16; 260];
                let mut written = 0usize;
                for ch in win_rel.chars() {
                    let mut tmp = [0u16; 2];
                    let enc = ch.encode_utf16(&mut tmp);
                    if written + enc.len() >= name_buf.len() {
                        break;
                    }
                    name_buf[written..written + enc.len()].copy_from_slice(enc);
                    written += enc.len();
                }
                name_buf[written] = 0;
                fd.cFileName = name_buf;

                std::ptr::write_unaligned(fgd_ptr.add(i), fd);
            }
            let _ = GlobalUnlock(hmem);
            Ok(hmem)
        }
    }

    fn build_drop_effect_hglobal() -> windows_core::Result<HGLOBAL> {
        unsafe {
            let hmem = GlobalAlloc(GHND, size_of::<u32>())?;
            let ptr = GlobalLock(hmem) as *mut u32;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err(Error::from_hresult(E_ABORT));
            }
            *ptr = DROPEFFECT_COPY.0;
            let _ = GlobalUnlock(hmem);
            Ok(hmem)
        }
    }
}

fn format_name_for_log(cf: u16) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClipboardFormatNameW(cf as u32, &mut buf) };
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        format!("CF_{cf}")
    }
}

impl IDataObject_Impl for VirtualFileDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows_core::Result<STGMEDIUM> {
        if pformatetcin.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        let fe = unsafe { &*pformatetcin };
        tracing::debug!(
            "ole_clipboard GetData cf={}({}) aspect={} lindex={} tymed=0x{:x}",
            fe.cfFormat,
            format_name_for_log(fe.cfFormat),
            fe.dwAspect,
            fe.lindex,
            fe.tymed
        );
        if fe.dwAspect != DVASPECT_CONTENT.0 {
            return Err(Error::from_hresult(DV_E_FORMATETC));
        }

        if fe.cfFormat == self.formats.file_descriptor_w {
            if (fe.tymed & (TYMED_HGLOBAL.0 as u32)) == 0 {
                return Err(Error::from_hresult(DV_E_TYMED));
            }
            let hmem = self.build_descriptor_hglobal()?;
            return Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: hmem },
                pUnkForRelease: ManuallyDrop::new(None),
            });
        }

        if fe.cfFormat == self.formats.preferred_drop_effect {
            if (fe.tymed & (TYMED_HGLOBAL.0 as u32)) == 0 {
                return Err(Error::from_hresult(DV_E_TYMED));
            }
            let hmem = VirtualFileDataObject::build_drop_effect_hglobal()?;
            return Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: hmem },
                pUnkForRelease: ManuallyDrop::new(None),
            });
        }

        if fe.cfFormat == self.formats.file_contents {
            if (fe.tymed & (TYMED_ISTREAM.0 as u32)) == 0 {
                return Err(Error::from_hresult(DV_E_TYMED));
            }
            if fe.lindex < 0 || (fe.lindex as usize) >= self.entries.len() {
                return Err(Error::from_hresult(DV_E_LINDEX));
            }
            if (self.is_cancelled)(self.offer_id) {
                return Err(Error::from_hresult(E_ABORT));
            }
            let entry = &self.entries[fe.lindex as usize];
            let display_name = entry
                .rel_path
                .rsplit('/')
                .next()
                .unwrap_or(&entry.rel_path)
                .to_string();
            let stream: IStream = RemoteFileStream {
                offer_id: self.offer_id,
                entry_index: entry.index,
                file_size: entry.size,
                display_name,
                pull_opener: self.pull_opener.clone(),
                is_cancelled: self.is_cancelled.clone(),
                inner: Mutex::new(StreamInner {
                    pos: 0,
                    handle: None,
                    buf: Vec::new(),
                    buf_off: 0,
                    eof: false,
                    aborted: false,
                }),
            }
            .into();

            return Ok(STGMEDIUM {
                tymed: TYMED_ISTREAM.0 as u32,
                u: STGMEDIUM_0 {
                    pstm: ManuallyDrop::new(Some(stream)),
                },
                pUnkForRelease: ManuallyDrop::new(None),
            });
        }

        Err(Error::from_hresult(DV_E_FORMATETC))
    }

    fn GetDataHere(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *mut STGMEDIUM,
    ) -> windows_core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        if pformatetc.is_null() {
            return E_POINTER;
        }
        let fe = unsafe { &*pformatetc };
        tracing::debug!(
            "ole_clipboard QueryGetData cf={}({}) aspect={} lindex={} tymed=0x{:x}",
            fe.cfFormat,
            format_name_for_log(fe.cfFormat),
            fe.dwAspect,
            fe.lindex,
            fe.tymed
        );
        if fe.dwAspect != DVASPECT_CONTENT.0 {
            return DV_E_FORMATETC;
        }
        if fe.cfFormat == self.formats.file_descriptor_w {
            return if (fe.tymed & (TYMED_HGLOBAL.0 as u32)) != 0 {
                S_OK
            } else {
                DV_E_TYMED
            };
        }
        if fe.cfFormat == self.formats.preferred_drop_effect {
            return if (fe.tymed & (TYMED_HGLOBAL.0 as u32)) != 0 {
                S_OK
            } else {
                DV_E_TYMED
            };
        }
        if fe.cfFormat == self.formats.file_contents {
            if (fe.tymed & (TYMED_ISTREAM.0 as u32)) == 0 {
                return DV_E_TYMED;
            }
            if fe.lindex == -1 || (fe.lindex >= 0 && (fe.lindex as usize) < self.entries.len()) {
                return S_OK;
            }
            return DV_E_LINDEX;
        }
        DV_E_FORMATETC
    }

    fn GetCanonicalFormatEtc(
        &self,
        pformatetcin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        if !pformatetcout.is_null() {
            unsafe {
                if !pformatetcin.is_null() {
                    *pformatetcout = *pformatetcin;
                }
                (*pformatetcout).ptd = std::ptr::null_mut();
            }
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        pformatetc: *const FORMATETC,
        pmedium: *const STGMEDIUM,
        frelease: windows_core::BOOL,
    ) -> windows_core::Result<()> {
        if !pformatetc.is_null() {
            let fe = unsafe { &*pformatetc };
            tracing::debug!(
                "ole_clipboard SetData cf={}({}) aspect={} lindex={} tymed=0x{:x} release={}",
                fe.cfFormat,
                format_name_for_log(fe.cfFormat),
                fe.dwAspect,
                fe.lindex,
                fe.tymed,
                frelease.as_bool()
            );
            let cf = fe.cfFormat;
            if cf == self.formats.performed_drop_effect
                || cf == self.formats.logical_performed_drop_effect
            {
                if frelease.as_bool() && !pmedium.is_null() {
                    unsafe { ReleaseStgMedium(pmedium as *mut STGMEDIUM) };
                }
                return Ok(());
            }
        }
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> windows_core::Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(Error::from_hresult(E_NOTIMPL));
        }
        let fmts = [
            FORMATETC {
                cfFormat: self.formats.file_descriptor_w,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            },
            FORMATETC {
                cfFormat: self.formats.file_contents,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_ISTREAM.0 as u32,
            },
            FORMATETC {
                cfFormat: self.formats.preferred_drop_effect,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            },
        ];
        unsafe { SHCreateStdEnumFmtEtc(&fmts) }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: windows_core::Ref<IAdviseSink>,
    ) -> windows_core::Result<u32> {
        Err(Error::from_hresult(OLE_E_ADVISENOTSUPPORTED))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> windows_core::Result<()> {
        Err(Error::from_hresult(OLE_E_ADVISENOTSUPPORTED))
    }

    fn EnumDAdvise(&self) -> windows_core::Result<IEnumSTATDATA> {
        Err(Error::from_hresult(OLE_E_ADVISENOTSUPPORTED))
    }
}

enum StaCommand {
    Publish {
        req: VirtualOfferRequest,
        reply: Sender<Result<u32>>,
    },
    ClearIfOurs {
        expected_offer_id: Option<u64>,
        reply: Sender<()>,
    },
}

struct StaThreadState {
    cmd_rx: Receiver<StaCommand>,
    active_obj: Option<(u64, IDataObject)>,
    hwnd: HWND,
}

thread_local! {
    static STA_STATE: RefCell<Option<StaThreadState>> = const { RefCell::new(None) };
}

fn drain_sta_commands() {
    STA_STATE.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return;
        };
        let Some(ref mut state) = *guard else {
            return;
        };
        while let Ok(cmd) = state.cmd_rx.try_recv() {
            match cmd {
                StaCommand::Publish { req, reply } => {
                    let offer_id = req.offer_id;
                    let data_obj: IDataObject = VirtualFileDataObject {
                        offer_id,
                        entries: req.entries,
                        pull_opener: req.pull_opener,
                        is_cancelled: req.is_cancelled,
                        formats: get_formats(),
                    }
                    .into();

                    let mut set_ok = Err(anyhow!("OleSetClipboard retry exhausted"));
                    for _ in 0..20 {
                        match unsafe { OleSetClipboard(&data_obj) } {
                            Ok(()) => {
                                let seq = unsafe { GetClipboardSequenceNumber() };
                                state.active_obj = Some((offer_id, data_obj.clone()));
                                info!(
                                    "ole_clipboard published virtual offer_id={offer_id} (seq={seq})"
                                );
                                set_ok = Ok(seq);
                                break;
                            }
                            Err(e) => {
                                set_ok = Err(anyhow!("OleSetClipboard failed: {e}"));
                                std::thread::sleep(Duration::from_millis(25));
                            }
                        }
                    }
                    let _ = reply.send(set_ok);
                }
                StaCommand::ClearIfOurs {
                    expected_offer_id,
                    reply,
                } => {
                    let should_clear = match (&state.active_obj, expected_offer_id) {
                        (Some((cur_id, _)), Some(exp_id)) => *cur_id == exp_id,
                        (Some(_), None) => true,
                        (None, _) => false,
                    };
                    if should_clear {
                        if let Some((_, ref cur)) = state.active_obj {
                            unsafe {
                                if OleIsCurrentClipboard(cur).is_ok() {
                                    let _ = OleSetClipboard(None);
                                }
                            }
                        }
                        state.active_obj = None;
                    }
                    let _ = reply.send(());
                }
            }
        }
    });
}

fn pump_sta_commands_nonblocking() {
    let hwnd_opt = STA_STATE.with(|cell| cell.try_borrow().ok().and_then(|g| g.as_ref().map(|s| s.hwnd)));
    if let Some(hwnd) = hwnd_opt {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(
                &mut msg,
                Some(hwnd),
                WM_IR_PUBLISH_OFFER,
                WM_IR_CLEAR_CLIPBOARD,
                PM_REMOVE,
            )
            .as_bool()
            {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        drain_sta_commands();
    }
}

unsafe extern "system" fn sta_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_IR_PUBLISH_OFFER || msg == WM_IR_CLEAR_CLIPBOARD {
        drain_sta_commands();
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

struct OleClipboardHost {
    hwnd_raw: isize,
    cmd_tx: Mutex<Sender<StaCommand>>,
}

fn ole_host_slot() -> &'static Mutex<Option<Arc<OleClipboardHost>>> {
    static HOST: OnceLock<Mutex<Option<Arc<OleClipboardHost>>>> = OnceLock::new();
    HOST.get_or_init(|| Mutex::new(None))
}

fn spawn_ole_host() -> Result<Arc<OleClipboardHost>> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<StaCommand>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();

    std::thread::Builder::new()
        .name("iremote-ole-clipboard-sta".to_string())
        .spawn(move || unsafe {
            let hr = OleInitialize(None);
            if hr.is_err() {
                let _ = ready_tx.send(Err(format!("OleInitialize failed: {hr:?}")));
                return;
            }
            let class_name = w!("iRemoteOleClipboardStaClass");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(sta_wnd_proc),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("CreateWindowExW failed: {e}")));
                    OleUninitialize();
                    return;
                }
            };

            STA_STATE.with(|cell| {
                *cell.borrow_mut() = Some(StaThreadState {
                    cmd_rx,
                    active_obj: None,
                    hwnd,
                });
            });

            let _ = ready_tx.send(Ok(hwnd.0 as isize));

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            STA_STATE.with(|cell| {
                *cell.borrow_mut() = None;
            });
            OleUninitialize();
        })
        .map_err(|e| anyhow!("failed spawning OLE STA thread: {e}"))?;

    let hwnd_raw = ready_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|e| anyhow!("OLE STA startup timeout: {e}"))?
        .map_err(|e| anyhow!("{e}"))?;

    Ok(Arc::new(OleClipboardHost {
        hwnd_raw,
        cmd_tx: Mutex::new(cmd_tx),
    }))
}

fn ole_host() -> Result<Arc<OleClipboardHost>> {
    let mut slot = ole_host_slot().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref existing) = *slot {
        return Ok(Arc::clone(existing));
    }
    let created = spawn_ole_host()?;
    *slot = Some(Arc::clone(&created));
    Ok(created)
}

fn reset_ole_host(dead: &Arc<OleClipboardHost>) {
    let mut slot = ole_host_slot().lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, dead)) {
        *slot = None;
    }
}

/// Publish a remote file/folder offer onto the local Windows clipboard using native Shell Virtual Files.
/// Zero bytes are downloaded until the user manually triggers Paste (`Ctrl+V` / Right-Click -> Paste).
pub fn publish_virtual_file_offer(req: VirtualOfferRequest) -> Result<u32> {
    let mut pending_req = Some(req);
    for attempt in 0..2 {
        let host = ole_host()?;
        let (reply_tx, reply_rx) = mpsc::channel();
        let req_to_send = pending_req.take().ok_or_else(|| anyhow!("missing virtual offer request"))?;
        let send_res = {
            let tx = host
                .cmd_tx
                .lock()
                .map_err(|_| anyhow!("OLE command channel lock poisoned"))?;
            tx.send(StaCommand::Publish {
                req: req_to_send,
                reply: reply_tx,
            })
        };
        match send_res {
            Ok(()) => {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(host.hwnd_raw as *mut c_void)),
                        WM_IR_PUBLISH_OFFER,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                return reply_rx
                    .recv_timeout(Duration::from_secs(8))
                    .map_err(|_| anyhow!("timed out waiting for OLE clipboard publish"))?;
            }
            Err(mpsc::SendError(StaCommand::Publish { req: returned, .. })) => {
                reset_ole_host(&host);
                if attempt == 0 {
                    warn!("ole_clipboard STA thread exited; respawning recovery STA thread");
                    pending_req = Some(returned);
                    continue;
                }
                return Err(anyhow!("OLE STA thread exited"));
            }
            Err(_) => {
                reset_ole_host(&host);
                return Err(anyhow!("OLE STA thread exited"));
            }
        }
    }
    Err(anyhow!("OLE STA thread exited"))
}

/// Remove our virtual file offer from the Windows clipboard if it is still the active clipboard owner.
/// When `expected_offer_id` is `Some(id)`, only clears if that exact offer is still active so closing
/// an old connection never clobbers a newer connection's published offer.
pub fn clear_virtual_clipboard_if_ours(expected_offer_id: Option<u64>) {
    let Ok(host) = ole_host() else {
        return;
    };
    let (reply_tx, reply_rx) = mpsc::channel();
    let send_res = host
        .cmd_tx
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send(StaCommand::ClearIfOurs {
            expected_offer_id,
            reply: reply_tx,
        });
    match send_res {
        Ok(()) => {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(host.hwnd_raw as *mut c_void)),
                    WM_IR_CLEAR_CLIPBOARD,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            let _ = reply_rx.recv_timeout(Duration::from_secs(2));
        }
        Err(_) => {
            reset_ole_host(&host);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use windows::Win32::System::Ole::OleGetClipboard;

    static CLIPBOARD_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn virtual_clipboard_pull_on_paste_and_cancel_roundtrip() {
        let _lock = CLIPBOARD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let payload: Vec<u8> = (0..200_000usize).map(|i| ((i * 31 + 7) & 0xFF) as u8).collect();
        let payload_arc = Arc::new(payload.clone());
        let open_count = Arc::new(AtomicUsize::new(0));
        let cancel_offer = Arc::new(AtomicBool::new(false));

        let open_count_cb = Arc::clone(&open_count);
        let payload_cb = Arc::clone(&payload_arc);
        let pull_opener: PullOpener = Arc::new(move |_oid, idx| {
            assert_eq!(idx, 1);
            open_count_cb.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = mpsc::sync_channel::<PullChunk>(4);
            let data = Arc::clone(&payload_cb);
            let cancel_flag = Arc::new(AtomicBool::new(false));
            let cancel_clone = Arc::clone(&cancel_flag);
            std::thread::spawn(move || {
                // Feed irregular chunk sizes (7777 bytes) to verify S_OK/S_FALSE assembly!
                for chunk in data.chunks(7777) {
                    if cancel_clone.load(Ordering::Acquire) {
                        let _ = tx.try_send(PullChunk::Aborted);
                        return;
                    }
                    if tx.send(PullChunk::Data(chunk.to_vec())).is_err() {
                        return;
                    }
                }
                let _ = tx.send(PullChunk::Eof);
            });
            Ok(PullStreamHandle {
                rx,
                cancelled: cancel_flag,
                on_explorer_cancel: Arc::new(|| {}),
            })
        });

        let cancel_check_flag = Arc::clone(&cancel_offer);
        let is_cancelled: OfferCancelledCheck =
            Arc::new(move |_oid| cancel_check_flag.load(Ordering::Acquire));

        let _seq = publish_virtual_file_offer(VirtualOfferRequest {
            offer_id: 42,
            entries: vec![
                VirtualFileEntry {
                    index: 0,
                    rel_path: "demo_dir".to_string(),
                    is_dir: true,
                    size: 0,
                    modified_filetime: 0,
                },
                VirtualFileEntry {
                    index: 1,
                    rel_path: "demo_dir/sample.bin".to_string(),
                    is_dir: false,
                    size: payload.len() as u64,
                    modified_filetime: 0,
                },
            ],
            pull_opener,
            is_cancelled,
        })
        .expect("publish virtual file offer");

        // Proof #1: Zero bytes pulled right after Ctrl+C / offer publish!
        assert_eq!(open_count.load(Ordering::SeqCst), 0);

        // Simulate Windows Explorer reading from clipboard on a separate STA thread.
        let open_count_rd = Arc::clone(&open_count);
        let cancel_rd = Arc::clone(&cancel_offer);
        let expected_payload = payload.clone();
        let handle = std::thread::spawn(move || unsafe {
            OleInitialize(None).expect("reader OleInitialize");
            let data_obj = OleGetClipboard().expect("OleGetClipboard");
            let fmts = get_formats();

            // 1. Read FileGroupDescriptorW
            let fe_desc = FORMATETC {
                cfFormat: fmts.file_descriptor_w,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            let mut stg_desc = data_obj.GetData(&fe_desc).expect("GetData descriptor");
            let hmem = stg_desc.u.hGlobal;
            let ptr = GlobalLock(hmem) as *const u8;
            assert!(!ptr.is_null());
            let count = std::ptr::read_unaligned(ptr as *const u32);
            assert_eq!(count, 2);
            let fgd_ptr = ptr.add(offset_of!(FILEGROUPDESCRIPTORW, fgd)) as *const FILEDESCRIPTORW;
            let fd0 = std::ptr::read_unaligned(fgd_ptr.add(0));
            let fd1 = std::ptr::read_unaligned(fgd_ptr.add(1));
            let f0_attr = fd0.dwFileAttributes;
            let f1_size = ((fd1.nFileSizeHigh as u64) << 32) | (fd1.nFileSizeLow as u64);
            let f1_name_arr = fd1.cFileName;
            let nul = f1_name_arr.iter().position(|&c| c == 0).unwrap_or(f1_name_arr.len());
            let f1_name = String::from_utf16_lossy(&f1_name_arr[..nul]);
            assert_eq!(f0_attr, FILE_ATTRIBUTE_DIRECTORY.0);
            assert_eq!(f1_size, expected_payload.len() as u64);
            assert_eq!(f1_name, r"demo_dir\sample.bin");
            let _ = GlobalUnlock(hmem);
            ReleaseStgMedium(&mut stg_desc);

            // Still 0 pulls after reading descriptors!
            assert_eq!(open_count_rd.load(Ordering::SeqCst), 0);

            // 2. Open IStream for entry 1, probe Stat() & Seek() -> STILL 0 pulls!
            let fe_content = FORMATETC {
                cfFormat: fmts.file_contents,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: 1,
                tymed: TYMED_ISTREAM.0 as u32,
            };
            let mut stg_stm = data_obj.GetData(&fe_content).expect("GetData file contents");
            let stm: IStream = (*stg_stm.u.pstm).clone().expect("IStream present");
            let mut stat = STATSTG::default();
            stm.Stat(&mut stat, STATFLAG_NONAME).expect("Stat");
            assert_eq!(stat.cbSize, expected_payload.len() as u64);
            let mut end_pos = 0u64;
            stm.Seek(0, STREAM_SEEK_END, Some(&mut end_pos)).expect("Seek end");
            assert_eq!(end_pos, expected_payload.len() as u64);
            let mut start_pos = 999u64;
            stm.Seek(0, STREAM_SEEK_SET, Some(&mut start_pos)).expect("Seek start");
            assert_eq!(start_pos, 0);
            assert_eq!(open_count_rd.load(Ordering::SeqCst), 0);

            // 3. Read entire file (manual Paste!) -> exact byte-for-byte match!
            let mut got = Vec::new();
            let mut chunk_buf = vec![0u8; 32 * 1024];
            loop {
                let mut nread = 0u32;
                let hr = stm.Read(
                    chunk_buf.as_mut_ptr() as *mut c_void,
                    chunk_buf.len() as u32,
                    Some(&mut nread),
                );
                assert!(hr == S_OK || hr == S_FALSE, "unexpected HRESULT {hr:?}");
                if nread == 0 {
                    break;
                }
                got.extend_from_slice(&chunk_buf[..nread as usize]);
                if hr == S_FALSE {
                    break;
                }
            }
            assert_eq!(got.len(), expected_payload.len());
            assert_eq!(got, expected_payload);
            assert_eq!(open_count_rd.load(Ordering::SeqCst), 1);
            drop(stm);
            ReleaseStgMedium(&mut stg_stm);

            // 4. Test mid-stream Cancel -> immediately returns E_ABORT!
            let mut stg_stm2 = data_obj.GetData(&fe_content).expect("GetData re-paste");
            let stm2: IStream = (*stg_stm2.u.pstm).clone().expect("IStream 2");
            let mut nread = 0u32;
            let hr1 = stm2.Read(chunk_buf.as_mut_ptr() as *mut c_void, 4096, Some(&mut nread));
            assert_eq!(hr1, S_OK);
            assert_eq!(nread, 4096);
            cancel_rd.store(true, Ordering::Release);
            let hr2 = stm2.Read(chunk_buf.as_mut_ptr() as *mut c_void, 4096, Some(&mut nread));
            assert_eq!(hr2, E_ABORT);
            drop(stm2);
            ReleaseStgMedium(&mut stg_stm2);
            drop(data_obj);
            OleUninitialize();
        });
        handle.join().expect("reader thread");
        clear_virtual_clipboard_if_ours(Some(42));
    }

    #[test]
    fn real_windows_shell_paste_roundtrip() {
        let _lock = CLIPBOARD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let payload: Vec<u8> = (0..128_000usize).map(|i| ((i * 17 + 3) & 0xFF) as u8).collect();
        let payload_arc = Arc::new(payload.clone());
        let pull_opener: PullOpener = Arc::new(move |_oid, _idx| {
            let (tx, rx) = mpsc::sync_channel::<PullChunk>(4);
            let data = Arc::clone(&payload_arc);
            std::thread::spawn(move || {
                for c in data.chunks(16384) {
                    if tx.send(PullChunk::Data(c.to_vec())).is_err() {
                        return;
                    }
                }
                let _ = tx.send(PullChunk::Eof);
            });
            Ok(PullStreamHandle {
                rx,
                cancelled: Arc::new(AtomicBool::new(false)),
                on_explorer_cancel: Arc::new(|| {}),
            })
        });

        let _seq = publish_virtual_file_offer(VirtualOfferRequest {
            offer_id: 99,
            entries: vec![VirtualFileEntry {
                index: 0,
                rel_path: "shell_pasted.bin".to_string(),
                is_dir: false,
                size: payload.len() as u64,
                modified_filetime: 0,
            }],
            pull_opener,
            is_cancelled: Arc::new(|_| false),
        })
        .expect("publish");

        let dest = std::env::temp_dir().join(format!("ir-shell-paste-{}", rand::random::<u32>()));
        let _ = std::fs::create_dir_all(&dest);
        let ps = format!(
            r#"
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class OleInitOnly {{
    [DllImport("ole32.dll")] public static extern int OleInitialize(IntPtr pv);
}}
"@
[void][OleInitOnly]::OleInitialize([IntPtr]::Zero)
$sh = New-Object -ComObject Shell.Application; $f = $sh.NameSpace('{}'); $pv = @($f.Self.Verbs()) | Where-Object {{ ($_.Name -replace '&','') -imatch '^(Paste|Dán)$' }} | Select-Object -First 1; Write-Output ('FOUND_VERB=' + $pv.Name); if ($pv) {{ $pv.DoIt() }}; Start-Sleep -Seconds 2
"#,
            dest.display()
        );
        let out = std::process::Command::new("powershell.exe")
            .args(["-STA", "-NoProfile", "-Command", &ps])
            .output()
            .expect("spawn powershell");
        eprintln!("PS stdout: {}", String::from_utf8_lossy(&out.stdout));
        eprintln!("PS stderr: {}", String::from_utf8_lossy(&out.stderr));
        let pasted = dest.join("shell_pasted.bin");
        let exists = pasted.exists();
        let len = std::fs::metadata(&pasted).map(|m| m.len()).unwrap_or(0);
        eprintln!("Pasted exists={exists} len={len} expected={}", payload.len());
        let ok = exists && std::fs::read(&pasted).ok().as_deref() == Some(payload.as_slice());
        let _ = std::fs::remove_dir_all(&dest);
        clear_virtual_clipboard_if_ours(Some(99));
        assert!(ok, "real Windows Shell Paste did not produce matching file!");
    }
}
