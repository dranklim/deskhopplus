// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

//! Windows inbox-library adapters for the platform-neutral helper services.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::ptr;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    GUID_DEVINTERFACE_HID, HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, HidD_FreePreparsedData,
    HidD_GetAttributes, HidD_GetPreparsedData, HidD_GetSerialNumberString, HidD_SetNumInputBuffers,
    HidP_GetCaps, PHIDP_PREPARSED_DATA,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_DEVICE_NOT_CONNECTED, ERROR_FILE_NOT_FOUND,
    ERROR_IO_PENDING, ERROR_NO_SUCH_DEVICE, ERROR_NOT_FOUND, ERROR_PATH_NOT_FOUND, GENERIC_READ,
    GENERIC_WRITE, GetLastError, GlobalFree, HANDLE, HGLOBAL, HWND, INVALID_HANDLE_VALUE, LPARAM,
    LocalFree, POINT, RECT, STATUS_SUCCESS, SetLastError, WAIT_OBJECT_0,
};
use windows_sys::Win32::Globalization::{CP_UTF8, MultiByteToWideChar};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    EnumDisplayMonitors, GetDIBits, GetObjectW, HBITMAP, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY,
    MonitorFromPoint,
};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_AES_ALGORITHM, BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO,
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION, BCRYPT_CHAIN_MODE_GCM, BCRYPT_CHAINING_MODE,
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptCloseAlgorithmProvider, BCryptDecrypt, BCryptDestroyKey,
    BCryptEncrypt, BCryptGenRandom, BCryptGenerateSymmetricKey, BCryptOpenAlgorithmProvider,
    BCryptSetProperty, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    CryptUnprotectData,
};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, PSID, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
    WriteFile,
};
use windows_sys::Win32::System::Com::{
    CLSCTX, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{CF_BITMAP, CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_READOBJECTS, OpenInputDesktop,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, ReleaseMutex, ResetEvent, Sleep,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::DragQueryFileW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, SetCursorPos, WM_APP,
};
use windows_sys::core::w;

use crate::clip::AeadProvider;
use crate::clipboard_host::{ClipboardWriteResult, NativeClipboard};
use crate::clipboard_image::{clipboard_image_representations, dib_to_png};
use crate::clipboard_logic::{
    ClipboardCopy, ImageFormat, all_files_are_images, select_image_format,
};
use crate::core::DhDisplayRect;
use crate::cursor::CursorPlatform;
use crate::file_read::{FileReadOutcome, read_offered};
use crate::hid_transport::{HidBackend, HidChannel, HidInterface};
use crate::secret_store::{Protection, RandomSource};
use crate::single_instance::InstanceLock;

type ClipboardLog = Rc<RefCell<Box<dyn FnMut(&str)>>>;

const FORMAT_TEXT: u32 = CF_UNICODETEXT as u32;
const FORMAT_BITMAP: u32 = CF_BITMAP as u32;
const FORMAT_DIB: u32 = CF_DIB as u32;
const FORMAT_DIBV5: u32 = CF_DIBV5 as u32;
const FORMAT_HDROP: u32 = CF_HDROP as u32;
pub const CLIPBOARD_READ_DONE_MESSAGE: u32 = WM_APP + 2;

trait ThreadCom {
    fn initialize(&self) -> i32;
    fn uninitialize(&self);
}

trait GlobalMemoryApi {
    fn size(&mut self, handle: HANDLE) -> usize;
    fn lock(&mut self, handle: HANDLE) -> *mut c_void;
    fn unlock(&mut self, handle: HANDLE);
    fn allocate(&mut self, bytes: usize) -> HGLOBAL;
    fn free(&mut self, handle: HGLOBAL);
}

struct WindowsThreadCom;
struct SystemGlobalMemoryApi;

impl ThreadCom for WindowsThreadCom {
    fn initialize(&self) -> i32 {
        unsafe { CoInitializeEx(ptr::null(), COINIT_MULTITHREADED as CLSCTX) }
    }

    fn uninitialize(&self) {
        unsafe {
            CoUninitialize();
        }
    }
}

impl GlobalMemoryApi for SystemGlobalMemoryApi {
    fn size(&mut self, handle: HANDLE) -> usize {
        unsafe { GlobalSize(handle) }
    }

    fn lock(&mut self, handle: HANDLE) -> *mut c_void {
        unsafe { GlobalLock(handle) }
    }

    fn unlock(&mut self, handle: HANDLE) {
        unsafe {
            GlobalUnlock(handle);
        }
    }

    fn allocate(&mut self, bytes: usize) -> HGLOBAL {
        unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }
    }

    fn free(&mut self, handle: HGLOBAL) {
        unsafe {
            GlobalFree(handle);
        }
    }
}

struct ComGuard<'a, C: ThreadCom> {
    com: &'a C,
    initialized: bool,
}

impl<'a, C: ThreadCom> ComGuard<'a, C> {
    fn new(com: &'a C) -> Self {
        Self {
            com,
            initialized: com.initialize() >= 0,
        }
    }
}

impl<C: ThreadCom> Drop for ComGuard<'_, C> {
    fn drop(&mut self) {
        if self.initialized {
            self.com.uninitialize();
        }
    }
}

pub struct WinClipboard {
    window: HWND,
    png_format: u32,
    log: ClipboardLog,
    pending_read: Option<Receiver<WinClipboardRead>>,
}

struct WinClipboardRead {
    notes: Vec<String>,
    sequence: u32,
    owner: usize,
    has_text: bool,
    has_image: bool,
    files: Vec<WinClipboardFile>,
    text: Vec<u8>,
    image: Vec<u8>,
}

struct WinClipboardFile {
    path: PathBuf,
    entry: crate::clip::FileEntry,
}

impl WinClipboard {
    pub fn new(window: HWND) -> Self {
        Self::new_with_log(window, |_| {})
    }

    pub fn new_with_log<F>(window: HWND, log: F) -> Self
    where
        F: FnMut(&str) + 'static,
    {
        let png_name = w!("PNG");
        let png_format = unsafe { RegisterClipboardFormatW(png_name) };
        Self {
            window,
            png_format,
            log: Rc::new(RefCell::new(Box::new(log))),
            pending_read: None,
        }
    }

    fn log(&self, message: &str) {
        (self.log.borrow_mut())(message);
    }

    fn open_for_write(&self) -> bool {
        match open_with_retry(self.window) {
            Some(attempt) => {
                if attempt > 1 {
                    self.log(&format!("the clipboard took {attempt} attempts to open"));
                }
                true
            }
            None => {
                self.log("another program held the clipboard open through 5 attempts");
                false
            }
        }
    }

    fn finish_read(&self, read: WinClipboardRead) -> ClipboardCopy {
        let file_entries: Vec<_> = read.files.iter().map(|file| file.entry.clone()).collect();
        let mut copy = ClipboardCopy {
            notes: read.notes,
            sequence: read.sequence,
            owner: read.owner,
            has_text: read.has_text,
            has_image: read.has_image,
            files: file_entries.clone(),
            read_files: None,
            text: read.text,
            image: read.image,
        };
        if read.files.is_empty() {
            return copy;
        }

        let log = Rc::clone(&self.log);
        let readable = read.files;
        copy.read_files = Some(Box::new(move |payload| {
            payload.clear();
            for WinClipboardFile { path, entry: file } in &readable {
                let result = read_offered(path, file.size, payload);
                let line = match result.outcome {
                    FileReadOutcome::Read if result.size_now > file.size => Some(format!(
                        "{} grew by {} bytes since the copy; the offered length was sent",
                        file.name,
                        result.size_now - file.size
                    )),
                    FileReadOutcome::Read => None,
                    FileReadOutcome::Shrank => Some(format!(
                        "{} is {} bytes now and {} were offered; it shrank since the copy, so the transfer was abandoned",
                        file.name, result.size_now, file.size
                    )),
                    FileReadOutcome::OpenFailed => Some(format!(
                        "{}: open failed, error {}",
                        file.name,
                        result.error.unwrap_or(0)
                    )),
                    FileReadOutcome::ReadFailed => Some(format!(
                        "{}: read failed, error {}",
                        file.name,
                        result.error.unwrap_or(0)
                    )),
                };
                if let Some(line) = line {
                    (log.borrow_mut())(&line);
                }
                if result.outcome != FileReadOutcome::Read {
                    return false;
                }
            }
            true
        }));
        copy
    }

    fn write_text_block(&self, utf8: &[u8]) -> Option<HGLOBAL> {
        let wide = utf8_to_wide(utf8)?;
        global_from_wide(&wide)
    }

    fn write_bundle_text_block(&self, utf8: &[u8]) -> Option<HGLOBAL> {
        if utf8.is_empty() {
            None
        } else {
            self.write_text_block(utf8)
        }
    }
}

fn read_clipboard_snapshot(png_format: u32, want_files: bool) -> WinClipboardRead {
    let mut read = WinClipboardRead {
        notes: Vec::new(),
        sequence: 0,
        owner: 0,
        has_text: false,
        has_image: false,
        files: Vec::new(),
        text: Vec::new(),
        image: Vec::new(),
    };

    // Avoid taking the clipboard open for formats this helper cannot carry.
    // Once an open succeeds, the format set is queried again under that lock
    // so a replacement between this fast check and the open cannot make the
    // captured contents disagree with the recorded sequence number.
    let preliminary = query_snapshot_formats(
        png_format,
        want_files,
        |format| unsafe { IsClipboardFormatAvailable(format) } != 0,
    );
    if preliminary.is_empty() {
        return read;
    }

    let Some((attempt, formats)) = open_and_query_snapshot_formats(
        png_format,
        want_files,
        || open_with_retry(ptr::null_mut()),
        |format| unsafe { IsClipboardFormatAvailable(format) } != 0,
    ) else {
        read.notes
            .push("another program held the clipboard open through 5 attempts".to_owned());
        return read;
    };
    if attempt > 1 {
        read.notes
            .push(format!("the clipboard took {attempt} attempts to open"));
    }
    read.has_text = formats.has_text;
    read.has_image = formats.has_image;

    read.sequence = unsafe { GetClipboardSequenceNumber() };
    read.owner = unsafe { GetClipboardOwner() as usize };
    if !formats.has_text && !formats.has_image && !formats.has_files {
        unsafe {
            CloseClipboard();
        }
        return read;
    }
    if formats.has_files {
        read.files = read_clipboard_files(&mut read.notes);
    }
    let entries: Vec<_> = read.files.iter().map(|file| file.entry.clone()).collect();
    let files_win = !entries.is_empty() && !(formats.has_image && all_files_are_images(&entries));
    if !files_win {
        if let Some((image, format)) = read_clipboard_image(png_format, formats.image_format) {
            read.image = image;
            read.notes.push(format!("captured image from {format}"));
        }
        if formats.has_text
            && let Some(text) = read_unicode_text(unsafe { GetClipboardData(FORMAT_TEXT) })
        {
            read.text = text;
        }
    }
    unsafe {
        CloseClipboard();
    }
    read
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SnapshotFormats {
    has_text: bool,
    has_image: bool,
    has_files: bool,
    image_format: ImageFormat,
}

impl SnapshotFormats {
    fn is_empty(self) -> bool {
        !self.has_text && !self.has_image && !self.has_files
    }
}

fn query_snapshot_formats<A>(png_format: u32, want_files: bool, mut available: A) -> SnapshotFormats
where
    A: FnMut(u32) -> bool,
{
    let has_text = available(FORMAT_TEXT);
    let has_png = png_format != 0 && available(png_format);
    let has_dibv5 = available(FORMAT_DIBV5);
    let has_dib = available(FORMAT_DIB);
    let has_bitmap = available(FORMAT_BITMAP);
    let image_format = select_image_format(has_png, has_dibv5, has_dib, has_bitmap);
    let has_image = image_format != ImageFormat::None;
    let has_files = want_files && available(FORMAT_HDROP);
    SnapshotFormats {
        has_text,
        has_image,
        has_files,
        image_format,
    }
}

fn open_and_query_snapshot_formats<O, A>(
    png_format: u32,
    want_files: bool,
    mut open: O,
    mut available: A,
) -> Option<(u32, SnapshotFormats)>
where
    O: FnMut() -> Option<u32>,
    A: FnMut(u32) -> bool,
{
    // Opening first makes the format answers and the contents belong to the
    // same clipboard generation. Querying availability before OpenClipboard
    // leaves a window where another app can replace the clipboard and this
    // reader records the new sequence while looking for the old formats.
    let attempt = open()?;
    let formats = query_snapshot_formats(png_format, want_files, &mut available);
    Some((attempt, formats))
}

fn read_clipboard_files(notes: &mut Vec<String>) -> Vec<WinClipboardFile> {
    let drop = unsafe { GetClipboardData(FORMAT_HDROP) };
    if drop.is_null() {
        return Vec::new();
    }
    let count = unsafe { DragQueryFileW(drop, u32::MAX, ptr::null_mut(), 0) };
    let mut readable = Vec::new();
    let mut skipped = 0u32;
    for index in 0..count {
        let length = unsafe { DragQueryFileW(drop, index, ptr::null_mut(), 0) } as usize;
        if length == 0 {
            skipped += 1;
            continue;
        }
        let mut path_buffer = vec![0u16; length + 1];
        let written = unsafe {
            DragQueryFileW(
                drop,
                index,
                path_buffer.as_mut_ptr(),
                path_buffer.len() as u32,
            )
        } as usize;
        if written == 0 {
            skipped += 1;
            continue;
        }
        let path = PathBuf::from(OsString::from_wide(&path_buffer[..written]));
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => metadata,
            _ => {
                skipped += 1;
                continue;
            }
        };
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        readable.push(WinClipboardFile {
            path,
            entry: crate::clip::FileEntry {
                name,
                size: metadata.len(),
            },
        });
    }
    if skipped > 0 {
        notes.push(format!(
            "{skipped} copied item(s) were not ordinary files — a folder is not carried — and were left out"
        ));
    }
    readable
}

fn read_clipboard_image(png_format: u32, format: ImageFormat) -> Option<(Vec<u8>, &'static str)> {
    match format {
        ImageFormat::Png => {
            let bytes = global_bytes(unsafe { GetClipboardData(png_format) });
            (!bytes.is_empty()).then_some((bytes, "registered PNG"))
        }
        ImageFormat::DibV5 => {
            let bytes = global_bytes(unsafe { GetClipboardData(FORMAT_DIBV5) });
            dib_to_png(&bytes).map(|png| (png, "CF_DIBV5"))
        }
        ImageFormat::Dib => {
            let bytes = global_bytes(unsafe { GetClipboardData(FORMAT_DIB) });
            dib_to_png(&bytes).map(|png| (png, "CF_DIB"))
        }
        ImageFormat::Bitmap => bitmap_to_png(unsafe { GetClipboardData(FORMAT_BITMAP) as HBITMAP })
            .map(|png| (png, "CF_BITMAP")),
        ImageFormat::None => None,
    }
}

impl NativeClipboard for WinClipboard {
    fn sequence_number(&mut self) -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    fn owner_token(&mut self) -> usize {
        unsafe { GetClipboardOwner() as usize }
    }

    fn helper_token(&self) -> usize {
        self.window as usize
    }

    fn slow_read_owner(&self) -> String {
        clipboard_owner_name()
    }

    fn read_snapshot(&mut self, want_files: bool) -> ClipboardCopy {
        let read = read_clipboard_snapshot(self.png_format, want_files);
        self.finish_read(read)
    }

    fn begin_read(&mut self, want_files: bool) -> Option<ClipboardCopy> {
        let (sender, receiver) = mpsc::channel();
        let png_format = self.png_format;
        let window = self.window as usize;
        let spawned = std::thread::Builder::new()
            .name("deskhop-clipboard-read".to_owned())
            .spawn(move || {
                let com = WindowsThreadCom;
                let _guard = ComGuard::new(&com);
                if sender
                    .send(read_clipboard_snapshot(png_format, want_files))
                    .is_ok()
                {
                    unsafe {
                        PostMessageW(window as HWND, CLIPBOARD_READ_DONE_MESSAGE, 0, 0);
                    }
                }
            });
        match spawned {
            Ok(_) => {
                self.pending_read = Some(receiver);
                None
            }
            Err(_) => {
                self.log("a clipboard read thread could not start; reading inline");
                Some(self.read_snapshot(want_files))
            }
        }
    }

    fn take_read(&mut self) -> Option<ClipboardCopy> {
        let result = self.pending_read.as_ref()?.try_recv();
        match result {
            Ok(read) => {
                self.pending_read = None;
                Some(self.finish_read(read))
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.pending_read = None;
                self.log("a clipboard read thread ended without returning a snapshot");
                Some(self.finish_read(WinClipboardRead {
                    notes: Vec::new(),
                    sequence: 0,
                    owner: 0,
                    has_text: false,
                    has_image: false,
                    files: Vec::new(),
                    text: Vec::new(),
                    image: Vec::new(),
                }))
            }
        }
    }

    fn write_text(&mut self, utf8: &[u8]) -> ClipboardWriteResult {
        let block = match self.write_text_block(utf8) {
            Some(block) => block,
            None => {
                if !utf8.is_empty() {
                    self.log(&format!(
                        "a payload of {} bytes would not convert to wide text; nothing was written",
                        utf8.len()
                    ));
                }
                return ClipboardWriteResult::rejected();
            }
        };
        if !self.open_for_write() {
            free_global(block);
            self.log("the content arrived but the clipboard would not open; it was not written");
            return ClipboardWriteResult::rejected();
        }
        unsafe {
            EmptyClipboard();
        }
        let wrote = unsafe { !SetClipboardData(FORMAT_TEXT, block).is_null() };
        if !wrote {
            free_global(block);
        }
        let result = if wrote {
            ClipboardWriteResult::accepted(unsafe { GetClipboardSequenceNumber() })
        } else {
            ClipboardWriteResult::rejected()
        };
        unsafe {
            CloseClipboard();
        }
        if !wrote {
            self.log("the clipboard refused an arriving payload; it is now empty");
        }
        result
    }

    fn write_image(&mut self, png: &[u8], expected_sequence: Option<u32>) -> ClipboardWriteResult {
        let representations = clipboard_image_representations(png);
        let png_block = (self.png_format != 0)
            .then(|| global_from_bytes(&representations.png))
            .flatten();
        let dibv5_block = global_from_bytes(&representations.dibv5);
        let dib_block = global_from_bytes(&representations.dib);
        if png_block.is_none() || dibv5_block.is_none() || dib_block.is_none() {
            if let Some(block) = png_block {
                free_global(block);
            }
            if let Some(block) = dibv5_block {
                free_global(block);
            }
            if let Some(block) = dib_block {
                free_global(block);
            }
            self.log(
                "an arriving image could not build PNG, CF_DIBV5, and CF_DIB; nothing was written",
            );
            return ClipboardWriteResult::rejected();
        }
        if !self.open_for_write() {
            if let Some(block) = png_block {
                free_global(block);
            }
            if let Some(block) = dibv5_block {
                free_global(block);
            }
            if let Some(block) = dib_block {
                free_global(block);
            }
            self.log("the image arrived but the clipboard would not open; it was not written");
            return ClipboardWriteResult::rejected();
        }
        if expected_sequence
            .is_some_and(|expected| expected != unsafe { GetClipboardSequenceNumber() })
        {
            unsafe {
                CloseClipboard();
            }
            if let Some(block) = png_block {
                free_global(block);
            }
            if let Some(block) = dibv5_block {
                free_global(block);
            }
            if let Some(block) = dib_block {
                free_global(block);
            }
            self.log("a prefetched image was discarded because a newer Windows copy exists");
            return ClipboardWriteResult::rejected();
        }

        unsafe {
            EmptyClipboard();
        }
        let png_block = png_block.unwrap();
        let png_written = unsafe { !SetClipboardData(self.png_format, png_block).is_null() };
        if !png_written {
            free_global(png_block);
        }
        let dibv5_written = if png_written {
            let block = dibv5_block.unwrap();
            let written = unsafe { !SetClipboardData(FORMAT_DIBV5, block).is_null() };
            if !written {
                free_global(block);
            }
            written
        } else {
            free_global(dibv5_block.unwrap());
            false
        };
        let dib_written = if png_written {
            let block = dib_block.unwrap();
            let written = unsafe { !SetClipboardData(FORMAT_DIB, block).is_null() };
            if !written {
                free_global(block);
            }
            written
        } else {
            free_global(dib_block.unwrap());
            false
        };
        let result = if png_written {
            let sequence = unsafe { GetClipboardSequenceNumber() };
            if dibv5_written && dib_written {
                ClipboardWriteResult::accepted(sequence)
            } else {
                ClipboardWriteResult::partial(sequence)
            }
        } else {
            ClipboardWriteResult::rejected()
        };
        unsafe {
            CloseClipboard();
        }
        self.log(&format!(
            "published arriving image as registered PNG (exact bytes), CF_DIBV5={} CF_DIB={} CF_BITMAP=no (no demonstrated compatibility need)",
            if dibv5_written { "yes" } else { "no" },
            if dib_written { "yes" } else { "no" }
        ));
        if !png_written {
            self.log("the clipboard refused an arriving image; it is now empty");
        }
        result
    }

    fn write_bundle(&mut self, utf8: &[u8], png: &[u8]) -> ClipboardWriteResult {
        let text_block = self.write_bundle_text_block(utf8);
        let representations = clipboard_image_representations(png);
        let png_block = (self.png_format != 0)
            .then(|| global_from_bytes(&representations.png))
            .flatten();
        let dibv5_block = global_from_bytes(&representations.dibv5);
        let dib_block = global_from_bytes(&representations.dib);
        if png_block.is_none() || dibv5_block.is_none() || dib_block.is_none() {
            if let Some(block) = text_block {
                free_global(block);
            }
            if let Some(block) = png_block {
                free_global(block);
            }
            if let Some(block) = dibv5_block {
                free_global(block);
            }
            if let Some(block) = dib_block {
                free_global(block);
            }
            self.log(
                "an arriving bundle's picture could not build PNG, CF_DIBV5, and CF_DIB; its text is written alone",
            );
            return self.write_text(utf8);
        }
        if text_block.is_none() {
            if let Some(block) = png_block {
                free_global(block);
            }
            if let Some(block) = dibv5_block {
                free_global(block);
            }
            if let Some(block) = dib_block {
                free_global(block);
            }
            self.log(
                "an arriving bundle's text would not convert to wide text; its picture is written alone",
            );
            return self.write_image(png, None);
        }
        if !self.open_for_write() {
            if let Some(block) = text_block {
                free_global(block);
            }
            if let Some(block) = png_block {
                free_global(block);
            }
            if let Some(block) = dibv5_block {
                free_global(block);
            }
            if let Some(block) = dib_block {
                free_global(block);
            }
            self.log("a bundle arrived but the clipboard would not open; it was not written");
            return ClipboardWriteResult::rejected();
        }

        unsafe {
            EmptyClipboard();
        }
        let formats = [FORMAT_TEXT, self.png_format, FORMAT_DIBV5, FORMAT_DIB];
        let mut blocks = [
            text_block.unwrap(),
            png_block.unwrap(),
            dibv5_block.unwrap(),
            dib_block.unwrap(),
        ];
        let mut written = [false; 4];
        for (index, format) in formats.iter().copied().enumerate() {
            let block = blocks[index];
            let result = if format == 0 {
                false
            } else {
                unsafe { !SetClipboardData(format, block).is_null() }
            };
            if result {
                blocks[index] = ptr::null_mut();
            } else {
                free_global(block);
            }
            written[index] = result;
        }
        let sequence = unsafe { GetClipboardSequenceNumber() };
        let result = if written.into_iter().any(|written| written) {
            ClipboardWriteResult::accepted(sequence)
        } else {
            ClipboardWriteResult::partial(sequence)
        };
        unsafe {
            CloseClipboard();
        }
        self.log(&format!(
            "published arriving bundle: CF_UNICODETEXT={} PNG={} CF_DIBV5={} CF_DIB={}",
            if written[0] { "yes" } else { "no" },
            if written[1] { "yes" } else { "no" },
            if written[2] { "yes" } else { "no" },
            if written[3] { "yes" } else { "no" }
        ));
        result
    }

    fn write_files(&mut self, paths: &[PathBuf]) -> ClipboardWriteResult {
        if paths.is_empty() {
            return ClipboardWriteResult::rejected();
        }
        let block = match global_from_paths(paths) {
            Some(block) => block,
            None => {
                self.log("a file list could not be allocated");
                return ClipboardWriteResult::rejected();
            }
        };
        if !self.open_for_write() {
            self.log(&format!(
                "the clipboard would not open for {} arriving file(s); they are on disk but cannot be pasted",
                paths.len()
            ));
            free_global(block);
            return ClipboardWriteResult::rejected();
        }
        unsafe {
            EmptyClipboard();
        }
        let wrote = unsafe { !SetClipboardData(FORMAT_HDROP, block).is_null() };
        if !wrote {
            free_global(block);
        }
        let sequence = unsafe { GetClipboardSequenceNumber() };
        let result = if wrote {
            ClipboardWriteResult::accepted(sequence)
        } else {
            ClipboardWriteResult::partial(sequence)
        };
        unsafe {
            CloseClipboard();
        }
        let message = if wrote {
            format!("{} file(s) written and put on the clipboard", paths.len())
        } else {
            format!(
                "the clipboard refused a list of {} arriving file(s)",
                paths.len()
            )
        };
        self.log(&message);
        result
    }
}

fn open_with_retry(window: HWND) -> Option<u32> {
    let mut delay = 10u32;
    for attempt in 1..=5 {
        if unsafe { OpenClipboard(window) } != 0 {
            return Some(attempt);
        }
        if attempt < 5 {
            unsafe {
                Sleep(delay);
            }
            delay *= 2;
        }
    }
    None
}

fn global_bytes(handle: HANDLE) -> Vec<u8> {
    global_bytes_with(&mut SystemGlobalMemoryApi, handle)
}

fn global_bytes_with(api: &mut impl GlobalMemoryApi, handle: HANDLE) -> Vec<u8> {
    if handle.is_null() {
        return Vec::new();
    }
    let size = api.size(handle);
    if size == 0 {
        return Vec::new();
    }
    let pointer = api.lock(handle);
    if pointer.is_null() {
        return Vec::new();
    }
    let result = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), size) }.to_vec();
    api.unlock(handle);
    result
}

fn global_from_bytes(bytes: &[u8]) -> Option<HGLOBAL> {
    global_from_bytes_with(&mut SystemGlobalMemoryApi, bytes)
}

fn global_from_bytes_with(api: &mut impl GlobalMemoryApi, bytes: &[u8]) -> Option<HGLOBAL> {
    if bytes.is_empty() {
        return None;
    }
    let block = api.allocate(bytes.len());
    if block.is_null() {
        return None;
    }
    let destination = api.lock(block);
    if destination.is_null() {
        free_global_with(api, block);
        return None;
    }
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), destination.cast::<u8>(), bytes.len());
    }
    api.unlock(block);
    Some(block)
}

fn global_from_wide(wide: &[u16]) -> Option<HGLOBAL> {
    global_from_wide_with(&mut SystemGlobalMemoryApi, wide)
}

fn wide_bytes_len(length: usize) -> Option<usize> {
    length
        .checked_add(1)?
        .checked_mul(std::mem::size_of::<u16>())
}

fn global_from_wide_with(api: &mut impl GlobalMemoryApi, wide: &[u16]) -> Option<HGLOBAL> {
    let bytes_len = wide_bytes_len(wide.len())?;
    let block = api.allocate(bytes_len);
    if block.is_null() {
        return None;
    }
    let destination = api.lock(block);
    if destination.is_null() {
        free_global_with(api, block);
        return None;
    }
    unsafe {
        ptr::copy_nonoverlapping(wide.as_ptr(), destination.cast::<u16>(), wide.len());
        *destination.cast::<u16>().add(wide.len()) = 0;
    }
    api.unlock(block);
    Some(block)
}

fn global_from_paths(paths: &[PathBuf]) -> Option<HGLOBAL> {
    global_from_paths_with(&mut SystemGlobalMemoryApi, paths)
}

fn path_payload_len(wide_len: usize) -> Option<usize> {
    let wide_bytes = wide_len.checked_mul(std::mem::size_of::<u16>())?;
    std::mem::size_of::<u32>()
        .checked_mul(5)?
        .checked_add(wide_bytes)
}

fn global_from_paths_with(api: &mut impl GlobalMemoryApi, paths: &[PathBuf]) -> Option<HGLOBAL> {
    let mut wide: Vec<u16> = Vec::new();
    for path in paths {
        wide.extend(path.as_os_str().encode_wide());
        wide.push(0);
    }
    wide.push(0);
    let bytes_len = path_payload_len(wide.len())?;
    let mut bytes = vec![0u8; bytes_len];
    bytes[0..4].copy_from_slice(&20u32.to_ne_bytes());
    bytes[16..20].copy_from_slice(&1u32.to_ne_bytes());
    for (index, character) in wide.into_iter().enumerate() {
        bytes[20 + index * 2..22 + index * 2].copy_from_slice(&character.to_ne_bytes());
    }
    global_from_bytes_with(api, &bytes)
}

fn free_global(block: HGLOBAL) {
    free_global_with(&mut SystemGlobalMemoryApi, block);
}

fn free_global_with(api: &mut impl GlobalMemoryApi, block: HGLOBAL) {
    if !block.is_null() {
        api.free(block);
    }
}

fn utf8_to_wide(utf8: &[u8]) -> Option<Vec<u16>> {
    if utf8.is_empty() {
        return Some(Vec::new());
    }
    let length = i32::try_from(utf8.len()).ok()?;
    let needed =
        unsafe { MultiByteToWideChar(CP_UTF8, 0, utf8.as_ptr(), length, ptr::null_mut(), 0) };
    if needed <= 0 {
        return None;
    }
    let mut wide = vec![0u16; needed as usize];
    let written = unsafe {
        MultiByteToWideChar(CP_UTF8, 0, utf8.as_ptr(), length, wide.as_mut_ptr(), needed)
    };
    (written == needed).then_some(wide)
}

fn read_unicode_text(handle: HANDLE) -> Option<Vec<u8>> {
    read_unicode_text_with(&mut SystemGlobalMemoryApi, handle)
}

fn read_unicode_text_with(api: &mut impl GlobalMemoryApi, handle: HANDLE) -> Option<Vec<u8>> {
    if handle.is_null() {
        return None;
    }
    let capacity = api.size(handle) / std::mem::size_of::<u16>();
    if capacity == 0 {
        return Some(Vec::new());
    }
    let pointer = api.lock(handle);
    if pointer.is_null() {
        return None;
    }
    let mut len = 0usize;
    let wide = pointer.cast::<u16>();
    while len < capacity && unsafe { *wide.add(len) } != 0 {
        len += 1;
    }
    let bytes =
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(wide, len) }).into_bytes();
    api.unlock(handle);
    Some(bytes)
}

fn bitmap_to_png(bitmap: HBITMAP) -> Option<Vec<u8>> {
    if bitmap.is_null() {
        return None;
    }
    let mut source = BITMAP::default();
    let got = unsafe {
        GetObjectW(
            bitmap.cast(),
            std::mem::size_of::<BITMAP>() as i32,
            (&mut source as *mut BITMAP).cast(),
        )
    };
    if got == 0 || source.bmWidth <= 0 || source.bmHeight <= 0 {
        return None;
    }
    let width = usize::try_from(source.bmWidth).ok()?;
    let height = usize::try_from(source.bmHeight).ok()?;
    let stride = width.checked_mul(4)?;
    let image_bytes = stride.checked_mul(height)?;
    let dc = unsafe { CreateCompatibleDC(ptr::null_mut()) };
    if dc.is_null() {
        return None;
    }
    let mut pixels = vec![0u8; image_bytes];
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: source.bmWidth,
            biHeight: source.bmHeight,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: image_bytes as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    let lines = unsafe {
        GetDIBits(
            dc,
            bitmap,
            0,
            source.bmHeight as u32,
            pixels.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    unsafe {
        DeleteDC(dc);
    }
    if lines != source.bmHeight {
        return None;
    }
    let mut dib = vec![0u8; 40 + pixels.len()];
    let header = unsafe {
        std::slice::from_raw_parts(
            (&info.bmiHeader as *const BITMAPINFOHEADER).cast::<u8>(),
            40,
        )
    };
    dib[..40].copy_from_slice(header);
    dib[40..].copy_from_slice(&pixels);
    dib_to_png(&dib)
}

pub struct DpapiProtection;

pub struct NamedMutexLock {
    handle: HANDLE,
    owned: bool,
}

impl Default for NamedMutexLock {
    fn default() -> Self {
        Self {
            handle: ptr::null_mut(),
            owned: false,
        }
    }
}

impl InstanceLock for NamedMutexLock {
    fn try_acquire(&mut self, name: &str) -> Result<bool, String> {
        if self.owned {
            return Ok(false);
        }
        let name = wide_with_nul(name);
        let handle = unsafe { CreateMutexW(ptr::null(), 1, name.as_ptr()) };
        if handle.is_null() {
            return Err(format!("CreateMutexW failed with Win32 error {}", unsafe {
                GetLastError()
            }));
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);
            }
            return Ok(false);
        }
        self.handle = handle;
        self.owned = true;
        Ok(true)
    }

    fn release(&mut self) {
        if self.handle.is_null() {
            return;
        }
        unsafe {
            if self.owned {
                ReleaseMutex(self.handle);
            }
            CloseHandle(self.handle);
        }
        self.handle = ptr::null_mut();
        self.owned = false;
    }
}

impl Drop for NamedMutexLock {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Default)]
pub struct WindowsCursorPlatform;

impl CursorPlatform for WindowsCursorPlatform {
    fn secure_desktop_active(&mut self) -> bool {
        let desktop = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
        if desktop.is_null() {
            return true;
        }
        unsafe {
            CloseDesktop(desktop);
        }
        false
    }

    fn foreground_is_higher_integrity(&mut self, detail: &mut String) -> bool {
        let foreground = unsafe { GetForegroundWindow() };
        if foreground.is_null() {
            return false;
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(foreground, &mut pid);
        }
        *detail = format!("pid={pid}");
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            detail.push_str(&format!(" not readable (error {})", unsafe {
                GetLastError()
            }));
            return true;
        }

        let mut path = [0u16; 260];
        let mut path_len = path.len() as u32;
        if unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut path_len) } != 0
        {
            let path = String::from_utf16_lossy(&path[..path_len as usize]);
            let name = path.rsplit('\\').next().unwrap_or(&path);
            detail.push(' ');
            detail.push_str(name);
        }
        let foreground_integrity = process_integrity(process);
        unsafe {
            CloseHandle(process);
        }
        let own_integrity = process_integrity(unsafe { GetCurrentProcess() });
        detail.push_str(&format!(
            " integrity=0x{foreground_integrity:x} own=0x{own_integrity:x}"
        ));
        foreground_integrity == 0 || own_integrity == 0 || foreground_integrity > own_integrity
    }

    fn set_cursor_and_verify(&mut self, x: i32, y: i32, failure_detail: &mut String) -> bool {
        if unsafe {
            SetLastError(0);
            SetCursorPos(x, y)
        } == 0
        {
            *failure_detail = format!("was refused (error {})", unsafe { GetLastError() });
            return false;
        }
        let mut actual = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut actual) } == 0 || actual.x != x || actual.y != y {
            *failure_detail = "was clamped or did not reach the requested position".to_owned();
            return false;
        }
        true
    }

    fn display_snapshot(
        &mut self,
        rects: &mut Vec<DhDisplayRect>,
        primary_index: &mut usize,
    ) -> bool {
        let mut displays = DisplayList::default();
        if unsafe {
            EnumDisplayMonitors(
                ptr::null_mut(),
                ptr::null(),
                Some(collect_monitor),
                (&mut displays as *mut DisplayList) as LPARAM,
            )
        } == 0
            || displays.monitors.is_empty()
        {
            return false;
        }

        let primary = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        *primary_index = displays
            .monitors
            .iter()
            .position(|(monitor, _)| *monitor == primary)
            .unwrap_or(0);
        rects.clear();
        rects.extend(displays.monitors.into_iter().map(|(_, rect)| rect));
        true
    }

    fn cursor_position(&mut self) -> Option<(i32, i32)> {
        let mut point = POINT { x: 0, y: 0 };
        (unsafe { GetCursorPos(&mut point) } != 0).then_some((point.x, point.y))
    }
}

#[derive(Default)]
struct DisplayList {
    monitors: Vec<(HMONITOR, DhDisplayRect)>,
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _: HDC,
    rect: *mut RECT,
    context: LPARAM,
) -> i32 {
    if rect.is_null() || context == 0 {
        return 1;
    }
    let rect = unsafe { *rect };
    let context = unsafe { &mut *(context as *mut DisplayList) };
    context.monitors.push((
        monitor,
        DhDisplayRect {
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        },
    ));
    1
}

fn process_integrity(process: HANDLE) -> u32 {
    let mut token: HANDLE = ptr::null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return 0;
    }
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, TokenIntegrityLevel, ptr::null_mut(), 0, &mut needed);
    }
    let mut storage = vec![0u8; needed as usize];
    let integrity = if needed != 0
        && unsafe {
            GetTokenInformation(
                token,
                TokenIntegrityLevel,
                storage.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } != 0
    {
        let label = storage.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        let sid: PSID = unsafe { (*label).Label.Sid };
        let count = if sid.is_null() {
            0
        } else {
            unsafe { *GetSidSubAuthorityCount(sid) }
        };
        if count == 0 {
            0
        } else {
            let rid = unsafe { GetSidSubAuthority(sid, u32::from(count - 1)) };
            if rid.is_null() { 0 } else { unsafe { *rid } }
        }
    } else {
        0
    };
    unsafe {
        CloseHandle(token);
    }
    integrity
}

impl Protection for DpapiProtection {
    fn protect(&mut self, plain: &[u8]) -> Option<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(plain.len()).ok()?,
            pbData: plain.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        let ok = unsafe {
            CryptProtectData(
                &input,
                w!("deskhopplus helper"),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pbData.is_null() {
            return None;
        }
        let result =
            unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
        unsafe {
            LocalFree(output.pbData.cast());
        }
        Some(result)
    }

    fn unprotect(&mut self, blob: &[u8]) -> Option<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(blob.len()).ok()?,
            pbData: blob.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pbData.is_null() {
            return None;
        }
        let result =
            unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
        secure_zero(unsafe {
            std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize)
        });
        unsafe {
            LocalFree(output.pbData.cast());
        }
        Some(result)
    }
}

pub struct BcryptRandom;

impl RandomSource for BcryptRandom {
    fn fill(&mut self, output: &mut [u8]) -> bool {
        let Ok(length) = u32::try_from(output.len()) else {
            return false;
        };
        unsafe {
            BCryptGenRandom(
                ptr::null_mut(),
                output.as_mut_ptr(),
                length,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            ) == STATUS_SUCCESS
        }
    }
}

pub struct CngAeadProvider {
    algorithm: *mut c_void,
}

impl CngAeadProvider {
    pub fn new() -> Option<Self> {
        let mut algorithm = ptr::null_mut();
        if unsafe {
            BCryptOpenAlgorithmProvider(&mut algorithm, BCRYPT_AES_ALGORITHM, ptr::null(), 0)
        } != STATUS_SUCCESS
        {
            return None;
        }
        let mode_len = 32u32;
        if unsafe {
            BCryptSetProperty(
                algorithm,
                BCRYPT_CHAINING_MODE,
                BCRYPT_CHAIN_MODE_GCM.cast(),
                mode_len,
                0,
            )
        } != STATUS_SUCCESS
        {
            unsafe {
                BCryptCloseAlgorithmProvider(algorithm, 0);
            }
            return None;
        }
        Some(Self { algorithm })
    }

    fn with_key(&self, key: &[u8; 32]) -> Option<*mut c_void> {
        let mut handle = ptr::null_mut();
        let status = unsafe {
            BCryptGenerateSymmetricKey(
                self.algorithm,
                &mut handle,
                ptr::null_mut(),
                0,
                key.as_ptr(),
                key.len() as u32,
                0,
            )
        };
        (status == STATUS_SUCCESS).then_some(handle)
    }
}

impl Drop for CngAeadProvider {
    fn drop(&mut self) {
        unsafe {
            BCryptCloseAlgorithmProvider(self.algorithm, 0);
        }
    }
}

impl AeadProvider for CngAeadProvider {
    fn seal(
        &mut self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        aad: &[u8],
        plaintext: &[u8],
        ciphertext: &mut [u8],
        tag: &mut [u8; 16],
    ) -> bool {
        if ciphertext.len() < plaintext.len() {
            return false;
        }
        let Some(key) = self.with_key(key) else {
            return false;
        };
        let mut info = authenticated_mode_info(nonce, aad, tag);
        let mut written = 0u32;
        let status = unsafe {
            BCryptEncrypt(
                key,
                plaintext.as_ptr(),
                plaintext.len() as u32,
                (&mut info as *mut BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO).cast(),
                ptr::null_mut(),
                0,
                ciphertext.as_mut_ptr(),
                ciphertext.len() as u32,
                &mut written,
                0,
            )
        };
        unsafe {
            BCryptDestroyKey(key);
        }
        status == STATUS_SUCCESS && written as usize == plaintext.len()
    }

    fn open(
        &mut self,
        key: &[u8; 32],
        nonce: &[u8; 12],
        aad: &[u8],
        ciphertext: &[u8],
        tag: &[u8; 16],
        plaintext: &mut [u8],
    ) -> bool {
        if plaintext.len() < ciphertext.len() {
            return false;
        }
        let Some(key) = self.with_key(key) else {
            return false;
        };
        let mut tag_copy = *tag;
        let mut info = authenticated_mode_info(nonce, aad, &mut tag_copy);
        let mut written = 0u32;
        let status = unsafe {
            BCryptDecrypt(
                key,
                ciphertext.as_ptr(),
                ciphertext.len() as u32,
                (&mut info as *mut BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO).cast(),
                ptr::null_mut(),
                0,
                plaintext.as_mut_ptr(),
                plaintext.len() as u32,
                &mut written,
                0,
            )
        };
        unsafe {
            BCryptDestroyKey(key);
        }
        if status != STATUS_SUCCESS || written as usize != ciphertext.len() {
            secure_zero(&mut plaintext[..ciphertext.len()]);
            return false;
        }
        true
    }
}

fn authenticated_mode_info(
    nonce: &[u8; 12],
    aad: &[u8],
    tag: &mut [u8; 16],
) -> BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
        cbSize: std::mem::size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32,
        dwInfoVersion: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION,
        pbNonce: nonce.as_ptr().cast_mut(),
        cbNonce: nonce.len() as u32,
        pbAuthData: if aad.is_empty() {
            ptr::null_mut()
        } else {
            aad.as_ptr().cast_mut()
        },
        cbAuthData: aad.len() as u32,
        pbTag: tag.as_mut_ptr(),
        cbTag: tag.len() as u32,
        ..Default::default()
    }
}

fn secure_zero(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe {
            ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

pub struct WinHidBackend {
    held: Rc<RefCell<HashMap<String, usize>>>,
}

impl Default for WinHidBackend {
    fn default() -> Self {
        Self {
            held: Rc::new(RefCell::new(HashMap::new())),
        }
    }
}

impl HidBackend for WinHidBackend {
    fn enumerate(&mut self) -> Result<Vec<HidInterface>, String> {
        let set = unsafe {
            SetupDiGetClassDevsW(
                &GUID_DEVINTERFACE_HID,
                ptr::null(),
                ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            )
        };
        if set == -1 {
            return Err(win32_error("SetupDiGetClassDevsW"));
        }

        let result = enumerate_interfaces(set, &self.held);
        unsafe {
            SetupDiDestroyDeviceInfoList(set);
        }
        result
    }

    fn open(&mut self, interface: &HidInterface) -> Result<Box<dyn HidChannel>, String> {
        let path = wide_with_nul(&interface.path);
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(hid_open_error(unsafe { GetLastError() }));
        }

        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            let error =
                win32_error_text("could not create a read event", unsafe { GetLastError() });
            unsafe {
                CloseHandle(handle);
            }
            return Err(error);
        }
        let open_warnings = if unsafe { HidD_SetNumInputBuffers(handle, 512) } == 0 {
            vec![win32_error_text(
                "could not deepen the input report buffer",
                unsafe { GetLastError() },
            )]
        } else {
            Vec::new()
        };
        self.held
            .borrow_mut()
            .insert(interface.path.clone(), handle as usize);
        Ok(Box::new(WinHidChannel {
            handle,
            event,
            overlapped: OVERLAPPED::default(),
            buffer: vec![0; usize::from(interface.input_report_bytes.max(65))],
            output_report_bytes: usize::from(interface.output_report_bytes),
            read_pending: false,
            path: interface.path.clone(),
            held: Rc::clone(&self.held),
            open_warnings,
        }))
    }
}

fn enumerate_interfaces(
    set: HDEVINFO,
    held: &Rc<RefCell<HashMap<String, usize>>>,
) -> Result<Vec<HidInterface>, String> {
    let mut found = Vec::new();
    let mut member = 0u32;
    loop {
        let mut interface = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        if unsafe {
            SetupDiEnumDeviceInterfaces(
                set,
                ptr::null(),
                &GUID_DEVINTERFACE_HID,
                member,
                &mut interface,
            )
        } == 0
        {
            break;
        }
        member += 1;

        let mut needed = 0u32;
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                set,
                &interface,
                ptr::null_mut(),
                0,
                &mut needed,
                ptr::null_mut(),
            );
        }
        if needed == 0 {
            continue;
        }
        let Some(needed) = usize::try_from(needed).ok() else {
            continue;
        };
        let Some(mut storage) = interface_detail_storage(needed) else {
            continue;
        };
        let detail = storage
            .as_mut_ptr()
            .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        unsafe {
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        }
        if unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                set,
                &interface,
                detail,
                needed as u32,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        } == 0
        {
            continue;
        }
        let detail_bytes = unsafe { std::slice::from_raw_parts(detail.cast::<u8>(), needed) };
        let Some(path) = interface_detail_path(detail_bytes) else {
            continue;
        };
        let held_handle = held.borrow().get(&path).copied();
        let (probe, borrowed) = match held_handle {
            Some(handle) => (handle as HANDLE, true),
            None => {
                let path = wide_with_nul(&path);
                let handle = unsafe {
                    CreateFileW(
                        path.as_ptr(),
                        0,
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        ptr::null(),
                        OPEN_EXISTING,
                        0,
                        ptr::null_mut(),
                    )
                };
                (handle, false)
            }
        };
        if probe == INVALID_HANDLE_VALUE {
            continue;
        }

        let interface = inspect_probe(probe, path);
        if !borrowed {
            unsafe {
                CloseHandle(probe);
            }
        }
        if let Some(interface) = interface {
            found.push(interface);
        }
    }
    Ok(found)
}

fn interface_detail_storage(needed: usize) -> Option<Vec<usize>> {
    if needed < std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() {
        return None;
    }
    Some(vec![0; needed.div_ceil(std::mem::size_of::<usize>())])
}

fn interface_detail_path(storage: &[u8]) -> Option<String> {
    let minimum = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    let offset = std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
    if storage.len() < minimum || storage.len() < offset.saturating_add(2) {
        return None;
    }
    let capacity = (storage.len() - offset) / std::mem::size_of::<u16>();
    let mut words = Vec::new();
    for index in 0..capacity {
        let word = unsafe {
            ptr::read_unaligned(
                storage
                    .as_ptr()
                    .add(offset + index * std::mem::size_of::<u16>())
                    .cast::<u16>(),
            )
        };
        if word == 0 {
            return (!words.is_empty()).then(|| String::from_utf16_lossy(&words));
        }
        words.push(word);
    }
    None
}

fn inspect_probe(probe: HANDLE, path: String) -> Option<HidInterface> {
    let mut attributes = HIDD_ATTRIBUTES {
        Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    if unsafe { HidD_GetAttributes(probe, &mut attributes) } == 0 {
        return None;
    }

    let mut preparsed: PHIDP_PREPARSED_DATA = 0;
    if unsafe { HidD_GetPreparsedData(probe, &mut preparsed) } == 0 {
        return None;
    }
    let mut caps = HIDP_CAPS::default();
    let described = unsafe { HidP_GetCaps(preparsed, &mut caps) == HIDP_STATUS_SUCCESS };
    unsafe {
        HidD_FreePreparsedData(preparsed);
    }
    if !described {
        return None;
    }

    let mut serial = [0u16; 256];
    unsafe {
        HidD_GetSerialNumberString(
            probe,
            serial.as_mut_ptr().cast(),
            (serial.len() * std::mem::size_of::<u16>()) as u32,
        );
    }
    let serial = unsafe { wide_slice_to_string(serial.as_ptr(), serial.len()) };
    Some(HidInterface {
        path,
        serial,
        vendor_id: attributes.VendorID,
        product_id: attributes.ProductID,
        usage_page: caps.UsagePage,
        usage: caps.Usage,
        input_report_bytes: caps.InputReportByteLength,
        output_report_bytes: caps.OutputReportByteLength,
    })
}

struct WinHidChannel {
    handle: HANDLE,
    event: HANDLE,
    overlapped: OVERLAPPED,
    buffer: Vec<u8>,
    output_report_bytes: usize,
    read_pending: bool,
    path: String,
    held: Rc<RefCell<HashMap<String, usize>>>,
    open_warnings: Vec<String>,
}

impl WinHidChannel {
    fn begin_read(&mut self) -> Result<(), String> {
        if self.read_pending {
            return Ok(());
        }
        self.overlapped = OVERLAPPED::default();
        self.overlapped.hEvent = self.event;
        unsafe {
            ResetEvent(self.event);
        }
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                self.handle,
                self.buffer.as_mut_ptr(),
                self.buffer.len() as u32,
                &mut read,
                &mut self.overlapped,
            )
        };
        if ok != 0 || unsafe { GetLastError() } == ERROR_IO_PENDING {
            self.read_pending = true;
            Ok(())
        } else {
            Err(win32_error("ReadFile"))
        }
    }
}

impl HidChannel for WinHidChannel {
    fn take_open_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.open_warnings)
    }

    fn poll_report(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, String> {
        self.begin_read()?;
        if unsafe { WaitForSingleObject(self.event, timeout_ms) } != WAIT_OBJECT_0 {
            return Ok(None);
        }
        let mut read = 0u32;
        let ok = unsafe { GetOverlappedResult(self.handle, &self.overlapped, &mut read, 0) };
        self.read_pending = false;
        if ok == 0 {
            return Err(win32_error("GetOverlappedResult"));
        }
        if read <= 1 {
            return Ok(Some(Vec::new()));
        }
        let read = read as usize;
        if read > self.buffer.len() {
            return Err(format!(
                "HID read returned {read} bytes into a {}-byte buffer",
                self.buffer.len()
            ));
        }
        Ok(Some(self.buffer[1..read].to_vec()))
    }

    fn write_report(&mut self, report: &[u8], timeout_ms: u32) -> Result<(), String> {
        let wire = windows_wire_report(report, self.output_report_bytes)?;
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            return Err(win32_error("CreateEventW"));
        }
        let mut overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut written = 0u32;
        let mut ok = unsafe {
            WriteFile(
                self.handle,
                wire.as_ptr(),
                wire.len() as u32,
                &mut written,
                &mut overlapped,
            )
        };
        if ok == 0 && unsafe { GetLastError() } == ERROR_IO_PENDING {
            if unsafe { WaitForSingleObject(event, timeout_ms) } == WAIT_OBJECT_0 {
                ok = unsafe { GetOverlappedResult(self.handle, &overlapped, &mut written, 0) };
            } else {
                unsafe {
                    CancelIoEx(self.handle, &overlapped);
                    GetOverlappedResult(self.handle, &overlapped, &mut written, 1);
                }
                ok = 0;
            }
        }
        let error = if ok == 0 {
            Some(win32_error("WriteFile"))
        } else if written as usize != wire.len() {
            Some(format!("WriteFile wrote {written} of {} bytes", wire.len()))
        } else {
            None
        };
        unsafe {
            CloseHandle(event);
        }
        error.map_or(Ok(()), Err)
    }

    fn wait_handle(&self) -> Option<usize> {
        Some(self.event as usize)
    }
}

impl Drop for WinHidChannel {
    fn drop(&mut self) {
        unsafe {
            if self.read_pending {
                CancelIoEx(self.handle, &self.overlapped);
                let mut ignored = 0u32;
                GetOverlappedResult(self.handle, &self.overlapped, &mut ignored, 1);
            }
            CloseHandle(self.event);
            CloseHandle(self.handle);
        }
        let mut held = self.held.borrow_mut();
        if held.get(&self.path).copied() == Some(self.handle as usize) {
            held.remove(&self.path);
        }
    }
}

fn windows_wire_report(report: &[u8], output_report_bytes: usize) -> Result<Vec<u8>, String> {
    if report.len() != 64 {
        return Err(format!(
            "HID transport can only write a 64-byte logical report, got {}",
            report.len()
        ));
    }
    let wire_len = report
        .len()
        .checked_add(1)
        .expect("a 64-byte report cannot overflow");
    if output_report_bytes < wire_len {
        return Err(format!(
            "the channel declares an {output_report_bytes}-byte output report, too small for a {wire_len}-byte report"
        ));
    }
    let mut wire = vec![0u8; output_report_bytes];
    wire[1..wire_len].copy_from_slice(report);
    Ok(wire)
}

fn wide_with_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn clipboard_owner_name() -> String {
    let owner = unsafe { GetClipboardOwner() };
    if owner.is_null() {
        return "no program (the clipboard has no owner)".to_owned();
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(owner, &mut pid);
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return format!("pid {pid}");
    }
    let mut path = [0u16; 260];
    let mut length = path.len() as u32;
    let named =
        unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length) } != 0;
    unsafe {
        CloseHandle(process);
    }
    if !named {
        return format!("pid {pid}");
    }
    let path = String::from_utf16_lossy(&path[..length as usize]);
    path.rsplit('\\').next().unwrap_or(&path).to_owned()
}

unsafe fn wide_slice_to_string(ptr: *const u16, capacity: usize) -> String {
    let mut len = 0;
    while len < capacity && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
}

fn win32_error(operation: &str) -> String {
    let error = unsafe { GetLastError() };
    win32_error_text(operation, error)
}

fn win32_error_text(operation: &str, error: u32) -> String {
    format!("{operation}: win32 error {error}")
}

fn device_is_gone(error: u32) -> bool {
    error == ERROR_FILE_NOT_FOUND
        || error == ERROR_PATH_NOT_FOUND
        || error == ERROR_NO_SUCH_DEVICE
        || error == ERROR_DEVICE_NOT_CONNECTED
        || error == ERROR_NOT_FOUND
}

fn hid_open_error(error: u32) -> String {
    win32_error_text(
        if device_is_gone(error) {
            "open failed: the device is no longer there"
        } else {
            "exclusive open refused"
        },
        error,
    )
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    struct FakeGlobalBlock {
        storage: Vec<u64>,
        len: usize,
    }

    impl FakeGlobalBlock {
        fn from_bytes(bytes: &[u8]) -> Self {
            let mut storage = vec![0u64; bytes.len().div_ceil(std::mem::size_of::<u64>())];
            if !bytes.is_empty() {
                unsafe {
                    ptr::copy_nonoverlapping(
                        bytes.as_ptr(),
                        storage.as_mut_ptr().cast::<u8>(),
                        bytes.len(),
                    );
                }
            }
            Self {
                storage,
                len: bytes.len(),
            }
        }

        fn as_bytes(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.storage.as_ptr().cast::<u8>(), self.len) }
        }

        fn as_mut_pointer(&mut self) -> *mut c_void {
            self.storage.as_mut_ptr().cast()
        }
    }

    #[derive(Default)]
    struct FakeGlobalMemoryApi {
        blocks: HashMap<usize, FakeGlobalBlock>,
        next_handle: usize,
        allocation_sizes: Vec<usize>,
        freed: Vec<usize>,
        unlocks: usize,
        fail_allocation: bool,
        fail_lock: bool,
    }

    impl FakeGlobalMemoryApi {
        fn insert(&mut self, bytes: &[u8]) -> HANDLE {
            self.next_handle += 1;
            let handle = self.next_handle as HANDLE;
            self.blocks
                .insert(self.next_handle, FakeGlobalBlock::from_bytes(bytes));
            handle
        }

        fn bytes(&self, handle: HANDLE) -> Option<&[u8]> {
            self.blocks
                .get(&(handle as usize))
                .map(FakeGlobalBlock::as_bytes)
        }
    }

    impl GlobalMemoryApi for FakeGlobalMemoryApi {
        fn size(&mut self, handle: HANDLE) -> usize {
            self.blocks
                .get(&(handle as usize))
                .map_or(0, |block| block.len)
        }

        fn lock(&mut self, handle: HANDLE) -> *mut c_void {
            if self.fail_lock {
                return ptr::null_mut();
            }
            self.blocks
                .get_mut(&(handle as usize))
                .map_or(ptr::null_mut(), FakeGlobalBlock::as_mut_pointer)
        }

        fn unlock(&mut self, _handle: HANDLE) {
            self.unlocks += 1;
        }

        fn allocate(&mut self, bytes: usize) -> HGLOBAL {
            self.allocation_sizes.push(bytes);
            if self.fail_allocation {
                return ptr::null_mut();
            }
            self.insert(&vec![0; bytes])
        }

        fn free(&mut self, handle: HGLOBAL) {
            let key = handle as usize;
            self.freed.push(key);
            self.blocks.remove(&key);
        }
    }

    #[test]
    fn global_byte_blocks_round_trip_and_unlock_once_per_use() {
        let mut api = FakeGlobalMemoryApi::default();
        let handle =
            global_from_bytes_with(&mut api, b"clipboard bytes").expect("memory is allocated");

        assert_eq!(api.allocation_sizes, vec![15]);
        assert_eq!(api.bytes(handle), Some(&b"clipboard bytes"[..]));
        assert_eq!(api.unlocks, 1);
        assert_eq!(
            global_bytes_with(&mut api, handle),
            b"clipboard bytes".to_vec()
        );
        assert_eq!(api.unlocks, 2);

        free_global_with(&mut api, handle);
        assert_eq!(api.freed, vec![handle as usize]);
        assert!(global_bytes_with(&mut api, handle).is_empty());
    }

    #[test]
    fn global_byte_allocation_and_lock_failures_release_only_owned_blocks() {
        let mut allocation_failed = FakeGlobalMemoryApi {
            fail_allocation: true,
            ..FakeGlobalMemoryApi::default()
        };
        assert!(global_from_bytes_with(&mut allocation_failed, b"abc").is_none());
        assert_eq!(allocation_failed.allocation_sizes, vec![3]);
        assert!(allocation_failed.freed.is_empty());
        assert_eq!(allocation_failed.unlocks, 0);

        let mut lock_failed = FakeGlobalMemoryApi {
            fail_lock: true,
            ..FakeGlobalMemoryApi::default()
        };
        assert!(global_from_bytes_with(&mut lock_failed, b"abc").is_none());
        assert_eq!(lock_failed.allocation_sizes, vec![3]);
        assert_eq!(lock_failed.freed, vec![1]);
        assert_eq!(lock_failed.unlocks, 0);
    }

    #[test]
    fn empty_null_zero_sized_and_unlockable_global_has_no_contents() {
        let mut api = FakeGlobalMemoryApi::default();

        assert!(global_from_bytes_with(&mut api, b"").is_none());
        assert!(api.allocation_sizes.is_empty());
        assert!(global_bytes_with(&mut api, ptr::null_mut()).is_empty());

        let empty = api.insert(&[]);
        assert!(global_bytes_with(&mut api, empty).is_empty());
        assert_eq!(api.unlocks, 0);

        let populated = api.insert(b"abc");
        let mut locked = FakeGlobalMemoryApi {
            blocks: std::mem::take(&mut api.blocks),
            fail_lock: true,
            ..FakeGlobalMemoryApi::default()
        };
        assert!(global_bytes_with(&mut locked, populated).is_empty());
        assert_eq!(locked.unlocks, 0);
    }

    #[test]
    fn wide_global_text_has_a_trailing_nul_and_frees_a_failed_lock() {
        let mut api = FakeGlobalMemoryApi::default();
        let wide = [0x0041, 0x4e2d, 0xd83d, 0xde00];
        let handle = global_from_wide_with(&mut api, &wide).expect("memory is allocated");
        let expected = [0x41, 0x00, 0x2d, 0x4e, 0x3d, 0xd8, 0x00, 0xde, 0x00, 0x00];

        assert_eq!(api.allocation_sizes, vec![10]);
        assert_eq!(api.bytes(handle), Some(&expected[..]));
        assert_eq!(api.unlocks, 1);

        let mut lock_failed = FakeGlobalMemoryApi {
            fail_lock: true,
            ..FakeGlobalMemoryApi::default()
        };
        assert!(global_from_wide_with(&mut lock_failed, &wide).is_none());
        assert_eq!(lock_failed.freed, vec![1]);
        assert_eq!(lock_failed.unlocks, 0);
    }

    #[test]
    fn hdrop_paths_use_the_wide_dropfiles_layout() {
        let mut api = FakeGlobalMemoryApi::default();
        let handle = global_from_paths_with(&mut api, &[PathBuf::from(r"C:\a")])
            .expect("memory is allocated");
        let bytes = api.bytes(handle).expect("the block exists");

        assert_eq!(api.allocation_sizes, vec![32]);
        assert_eq!(&bytes[0..4], &20u32.to_ne_bytes());
        assert!(bytes[4..16].iter().all(|byte| *byte == 0));
        assert_eq!(&bytes[16..20], &1u32.to_ne_bytes());
        assert_eq!(
            &bytes[20..],
            &[b'C', 0, b':', 0, b'\\', 0, b'a', 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn unicode_text_stops_at_the_first_nul_and_replaces_unpaired_surrogates() {
        let mut api = FakeGlobalMemoryApi::default();
        let handle = api.insert(&[b'A', 0, 0, 0, b'B', 0, 0, 0xd8, b'C', 0, 0, 0]);

        assert_eq!(
            read_unicode_text_with(&mut api, handle),
            Some(b"A".to_vec())
        );
        assert_eq!(api.unlocks, 1);

        let handle = api.insert(&[0, 0xd8, b'C', 0]);
        assert_eq!(
            read_unicode_text_with(&mut api, handle),
            Some(vec![0xef, 0xbf, 0xbd, b'C'])
        );
        assert_eq!(api.unlocks, 2);
    }

    #[test]
    fn unicode_text_handles_absent_blocks_failed_locks_and_missing_terminators() {
        let mut api = FakeGlobalMemoryApi::default();
        assert_eq!(read_unicode_text_with(&mut api, ptr::null_mut()), None);

        let untruncated = api.insert(&[b'A', 0, b'B', 0, b'C', 0]);
        assert_eq!(
            read_unicode_text_with(&mut api, untruncated),
            Some(b"ABC".to_vec())
        );
        assert_eq!(api.unlocks, 1);

        let empty = api.insert(&[]);
        assert_eq!(read_unicode_text_with(&mut api, empty), Some(Vec::new()));
        assert_eq!(api.unlocks, 1);

        let mut lock_failed = FakeGlobalMemoryApi {
            blocks: std::mem::take(&mut api.blocks),
            fail_lock: true,
            ..FakeGlobalMemoryApi::default()
        };
        assert_eq!(read_unicode_text_with(&mut lock_failed, untruncated), None);
        assert_eq!(lock_failed.unlocks, 0);
    }

    #[test]
    fn global_length_arithmetic_rejects_overflow() {
        assert_eq!(wide_bytes_len(usize::MAX), None);
        assert_eq!(path_payload_len(usize::MAX), None);

        let mut api = FakeGlobalMemoryApi::default();
        free_global_with(&mut api, ptr::null_mut());
        assert!(api.freed.is_empty());
    }

    #[test]
    fn system_global_memory_adapter_allocates_locks_reads_and_frees_a_block() {
        let mut api = SystemGlobalMemoryApi;
        let handle = api.allocate(64);
        assert!(!handle.is_null());

        let size = api.size(handle);
        assert!(size >= 64);
        let destination = api.lock(handle);
        assert!(!destination.is_null());
        unsafe {
            ptr::write_bytes(destination.cast::<u8>(), 0x5a, size);
        }
        api.unlock(handle);

        assert_eq!(global_bytes_with(&mut api, handle), vec![0x5a; size]);
        api.free(handle);
    }

    #[test]
    fn snapshot_formats_are_queried_only_after_the_clipboard_is_open() {
        let events = RefCell::new(Vec::new());
        let (attempt, formats) = open_and_query_snapshot_formats(
            0xC000,
            true,
            || {
                events.borrow_mut().push("open");
                Some(2)
            },
            |format| {
                events.borrow_mut().push("query");
                matches!(format, FORMAT_TEXT | FORMAT_DIBV5 | FORMAT_HDROP)
            },
        )
        .expect("opening succeeded");
        let events = events.into_inner();

        assert_eq!(attempt, 2);
        assert_eq!(events.first(), Some(&"open"));
        assert!(events[1..].iter().all(|event| *event == "query"));
        assert_eq!(events.len(), 7);
        assert!(formats.has_text);
        assert!(formats.has_image);
        assert_eq!(formats.image_format, ImageFormat::DibV5);
        assert!(formats.has_files);
    }

    #[test]
    fn an_unavailable_clipboard_is_never_queried_for_formats() {
        let mut queried = false;
        let result = open_and_query_snapshot_formats(
            0xC000,
            true,
            || None,
            |_| {
                queried = true;
                true
            },
        );

        assert_eq!(result, None);
        assert!(!queried);
    }

    #[test]
    fn a_wider_hid_output_report_keeps_the_wire_prefix_and_declared_length() {
        let mut logical = [0xA5; 64];
        logical[0] = 1;

        let wire = windows_wire_report(&logical, 80).expect("an 80-byte report is valid");

        assert_eq!(wire.len(), 80);
        assert_eq!(wire[0], 0);
        assert_eq!(&wire[1..65], &logical);
        assert!(wire[65..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn a_short_hid_output_report_is_refused_before_write() {
        assert!(windows_wire_report(&[0; 64], 64).is_err());
    }

    #[test]
    fn malformed_utf8_text_is_converted_with_windows_replacement_characters() {
        assert_eq!(utf8_to_wide(&[]), Some(Vec::new()));
        assert_eq!(
            utf8_to_wide(&[b'a', 0xff, b'b']),
            Some(vec![u16::from(b'a'), 0xfffd, u16::from(b'b')])
        );
    }

    #[test]
    fn empty_bundle_text_is_unavailable_so_the_picture_can_be_written_alone() {
        let clipboard = WinClipboard::new(ptr::null_mut());

        assert!(clipboard.write_bundle_text_block(&[]).is_none());
    }

    #[test]
    fn hid_open_errors_distinguish_removal_from_sharing_contention() {
        assert_eq!(
            hid_open_error(ERROR_DEVICE_NOT_CONNECTED),
            "open failed: the device is no longer there: win32 error 1167"
        );
        assert_eq!(
            hid_open_error(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION),
            "exclusive open refused: win32 error 32"
        );
    }

    #[test]
    fn device_interface_paths_are_bounded_by_the_detail_buffer() {
        let offset = std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
        let minimum = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        assert!(interface_detail_storage(minimum - 1).is_none());
        assert!(interface_detail_path(&vec![0; minimum - 1]).is_none());

        let mut unterminated = vec![0; offset + 6];
        unterminated[offset..offset + 2].copy_from_slice(&u16::from(b'A').to_ne_bytes());
        unterminated[offset + 2..offset + 4].copy_from_slice(&u16::from(b'B').to_ne_bytes());
        unterminated[offset + 4..offset + 6].copy_from_slice(&u16::from(b'C').to_ne_bytes());
        assert!(interface_detail_path(&unterminated).is_none());

        let empty = vec![0; offset + 2];
        assert!(interface_detail_path(&empty).is_none());

        let path = r"\?\hid#vid_1209&pid_0001";
        let mut valid = vec![0; offset + (path.len() + 1) * std::mem::size_of::<u16>()];
        valid[offset..offset + 2].copy_from_slice(&u16::from(b'\\').to_ne_bytes());
        for (index, word) in path.encode_utf16().enumerate() {
            let at = offset + index * 2;
            valid[at..at + 2].copy_from_slice(&word.to_ne_bytes());
        }
        assert_eq!(
            interface_detail_path(&valid).as_deref(),
            Some(r"\?\hid#vid_1209&pid_0001")
        );
    }

    #[test]
    fn clipboard_read_threads_balance_successful_com_initialization() {
        use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

        struct FakeCom {
            result: AtomicI32,
            uninitialized: AtomicUsize,
        }

        impl ThreadCom for FakeCom {
            fn initialize(&self) -> i32 {
                self.result.load(Ordering::Relaxed)
            }

            fn uninitialize(&self) {
                self.uninitialized.fetch_add(1, Ordering::Relaxed);
            }
        }

        let successful = FakeCom {
            result: AtomicI32::new(0),
            uninitialized: AtomicUsize::new(0),
        };
        {
            let _guard = ComGuard::new(&successful);
        }
        assert_eq!(successful.uninitialized.load(Ordering::Relaxed), 1);

        let already_initialized = FakeCom {
            result: AtomicI32::new(1),
            uninitialized: AtomicUsize::new(0),
        };
        {
            let _guard = ComGuard::new(&already_initialized);
        }
        assert_eq!(already_initialized.uninitialized.load(Ordering::Relaxed), 1);

        let refused = FakeCom {
            result: AtomicI32::new(-2_147_467_101),
            uninitialized: AtomicUsize::new(0),
        };
        {
            let _guard = ComGuard::new(&refused);
        }
        assert_eq!(refused.uninitialized.load(Ordering::Relaxed), 0);
    }
}
