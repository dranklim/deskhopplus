// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

//! Windows inbox-library adapters for the platform-neutral helper services.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;
use std::sync::Arc;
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
use crate::file_read::{FileReadOutcome, FileReadResult, read_offered};
use crate::hid_transport::{HidBackend, HidChannel, HidInterface};
use crate::secret_store::{Protection, RandomSource};
use crate::single_instance::InstanceLock;
use crate::virtual_clipboard::VirtualFileSet;
use crate::virtual_ole::{
    PublishedVirtualClipboard, SystemVirtualClipboardApi, VirtualClipboardApi,
};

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

trait ClipboardApi {
    fn register_png_format(&self) -> u32;
    fn available(&self, format: u32) -> bool;
    fn data(&self, format: u32) -> HANDLE;
    fn sequence_number(&self) -> u32;
    fn owner(&self) -> usize;
    fn open(&self, window: HWND) -> bool;
    fn close(&self);
    fn sleep(&self, milliseconds: u32);
    fn empty(&self);
    fn set_data(&self, format: u32, block: HANDLE) -> bool;
    fn drop_count(&self, drop: HANDLE) -> u32;
    fn drop_length(&self, drop: HANDLE, index: u32) -> usize;
    fn drop_path(&self, drop: HANDLE, index: u32, buffer: &mut [u16]) -> usize;
}

trait BitmapApi {
    fn dimensions(&self, bitmap: HBITMAP) -> (i32, i32);
    fn create_compatible_dc(&self) -> HDC;
    fn dibits(
        &self,
        dc: HDC,
        bitmap: HBITMAP,
        width: i32,
        height: i32,
        pixels: &mut [u8],
        info: &mut BITMAPINFO,
    ) -> i32;
    fn delete_dc(&self, dc: HDC);
}

trait ClipboardRead: Send + Sync {
    fn read(&self, png_format: u32, want_files: bool) -> WinClipboardRead;
}

trait ClipboardReadSpawner {
    fn spawn(&self, task: Box<dyn FnOnce() + Send>) -> bool;
}

trait MutexApi {
    fn create(&self, name: &[u16]) -> (HANDLE, u32);
    fn release(&self, handle: HANDLE);
    fn close(&self, handle: HANDLE);
}

trait CursorSystemApi {
    fn open_input_desktop(&self) -> HANDLE;
    fn close_desktop(&self, desktop: HANDLE);
    fn foreground_window(&self) -> HWND;
    fn window_process_id(&self, window: HWND) -> u32;
    fn open_process(&self, pid: u32) -> (HANDLE, u32);
    fn process_name(&self, process: HANDLE) -> (bool, Vec<u16>);
    fn close_handle(&self, handle: HANDLE);
    fn current_process(&self) -> HANDLE;
    fn set_cursor(&self, x: i32, y: i32) -> (bool, u32);
    fn cursor_position(&self) -> (bool, i32, i32);
    fn monitors(&self) -> (bool, Vec<MonitorSnapshot>);
    fn primary_monitor(&self) -> usize;
    fn open_process_token(&self, process: HANDLE) -> (HANDLE, u32);
    fn token_buffer_size(&self, token: HANDLE) -> u32;
    fn token_integrity(&self, token: HANDLE, needed: u32) -> (bool, Vec<u8>);
    fn subauthority_count_pointer(&self, sid: PSID) -> *mut u8;
    fn subauthority_pointer(&self, sid: PSID, index: u32) -> *mut u32;
}

trait DpapiApi {
    fn protect(&self, input: &CRYPT_INTEGER_BLOB) -> (i32, CRYPT_INTEGER_BLOB);
    fn unprotect(&self, input: &CRYPT_INTEGER_BLOB) -> (i32, CRYPT_INTEGER_BLOB);
    fn free(&self, pointer: *mut c_void);
}

trait BcryptRandomApi {
    fn generate(&self, output: &mut [u8], length: u32) -> bool;
}

trait CngApi {
    fn open_algorithm(&self) -> usize;
    fn set_gcm(&self, algorithm: usize) -> bool;
    fn close_algorithm(&self, algorithm: usize);
    fn generate_key(&self, algorithm: usize, key: &[u8; 32]) -> usize;
    fn destroy_key(&self, key: usize);
    fn encrypt(
        &self,
        key: usize,
        nonce: &[u8; 12],
        aad: &[u8],
        plaintext: &[u8],
        ciphertext: &mut [u8],
        tag: &mut [u8; 16],
    ) -> (bool, usize);
    fn decrypt(
        &self,
        key: usize,
        nonce: &[u8; 12],
        aad: &[u8],
        ciphertext: &[u8],
        tag: &[u8; 16],
        plaintext: &mut [u8],
    ) -> (bool, usize);
}

trait HidSystemApi {
    fn open_set(&self) -> (HDEVINFO, u32);
    fn close_set(&self, set: HDEVINFO);
    fn enumerate_interface(
        &self,
        set: HDEVINFO,
        member: u32,
        interface: *mut SP_DEVICE_INTERFACE_DATA,
    ) -> bool;
    fn detail_size(&self, set: HDEVINFO, interface: &SP_DEVICE_INTERFACE_DATA) -> u32;
    fn interface_detail(
        &self,
        set: HDEVINFO,
        interface: &SP_DEVICE_INTERFACE_DATA,
        detail: *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W,
        needed: u32,
    ) -> bool;
    fn create_file(&self, path: &str, access: u32, share: u32, flags: u32) -> (HANDLE, u32);
    fn close_handle(&self, handle: HANDLE);
    fn attributes(&self, handle: HANDLE) -> (bool, u16, u16);
    fn get_preparsed(&self, handle: HANDLE, output: *mut PHIDP_PREPARSED_DATA) -> bool;
    fn get_caps(&self, preparsed: PHIDP_PREPARSED_DATA, output: *mut HIDP_CAPS) -> bool;
    fn free_preparsed(&self, preparsed: PHIDP_PREPARSED_DATA);
    fn serial(&self, handle: HANDLE) -> Vec<u16>;
    fn set_input_buffers(&self, handle: HANDLE, count: u32) -> (bool, u32);
    fn create_event(&self) -> (HANDLE, u32);
    fn reset_event(&self, event: HANDLE) -> bool;
    fn read_file(
        &self,
        handle: HANDLE,
        buffer: &mut [u8],
        overlapped: *mut OVERLAPPED,
    ) -> (bool, u32);
    fn wait_event(&self, event: HANDLE, timeout_ms: u32) -> bool;
    fn overlapped_result(
        &self,
        handle: HANDLE,
        overlapped: &mut OVERLAPPED,
        wait: bool,
    ) -> (bool, u32, u32);
    fn cancel_io(&self, handle: HANDLE, overlapped: &OVERLAPPED);
    fn write_file(
        &self,
        handle: HANDLE,
        bytes: &[u8],
        overlapped: &mut OVERLAPPED,
    ) -> (bool, u32, u32);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MonitorSnapshot {
    handle: usize,
    rect: DhDisplayRect,
}

struct WindowsThreadCom;
struct SystemGlobalMemoryApi;
struct SystemClipboardApi;
struct SystemBitmapApi;
struct SystemClipboardRead;
struct ThreadClipboardReadSpawner;
struct SystemMutexApi;
struct SystemCursorSystemApi;
struct SystemDpapiApi;
struct SystemRandomApi;
struct SystemCngApi;
struct SystemHidApi;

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

impl ClipboardApi for SystemClipboardApi {
    fn register_png_format(&self) -> u32 {
        unsafe { RegisterClipboardFormatW(w!("PNG")) }
    }

    fn available(&self, format: u32) -> bool {
        unsafe { IsClipboardFormatAvailable(format) != 0 }
    }

    fn data(&self, format: u32) -> HANDLE {
        unsafe { GetClipboardData(format) }
    }

    fn sequence_number(&self) -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    fn owner(&self) -> usize {
        unsafe { GetClipboardOwner() as usize }
    }

    fn open(&self, window: HWND) -> bool {
        unsafe { OpenClipboard(window) != 0 }
    }

    fn close(&self) {
        unsafe {
            CloseClipboard();
        }
    }

    fn sleep(&self, milliseconds: u32) {
        unsafe {
            Sleep(milliseconds);
        }
    }

    fn empty(&self) {
        unsafe {
            EmptyClipboard();
        }
    }

    fn set_data(&self, format: u32, block: HANDLE) -> bool {
        unsafe { !SetClipboardData(format, block).is_null() }
    }

    fn drop_count(&self, drop: HANDLE) -> u32 {
        unsafe { DragQueryFileW(drop, u32::MAX, ptr::null_mut(), 0) }
    }

    fn drop_length(&self, drop: HANDLE, index: u32) -> usize {
        unsafe { DragQueryFileW(drop, index, ptr::null_mut(), 0) as usize }
    }

    fn drop_path(&self, drop: HANDLE, index: u32, buffer: &mut [u16]) -> usize {
        unsafe { DragQueryFileW(drop, index, buffer.as_mut_ptr(), buffer.len() as u32) as usize }
    }
}

impl BitmapApi for SystemBitmapApi {
    fn dimensions(&self, bitmap: HBITMAP) -> (i32, i32) {
        let mut source = BITMAP::default();
        let got = unsafe {
            GetObjectW(
                bitmap.cast(),
                std::mem::size_of::<BITMAP>() as i32,
                (&mut source as *mut BITMAP).cast(),
            )
        };
        if got == 0 {
            (0, 0)
        } else {
            (source.bmWidth, source.bmHeight)
        }
    }

    fn create_compatible_dc(&self) -> HDC {
        unsafe { CreateCompatibleDC(ptr::null_mut()) }
    }

    fn dibits(
        &self,
        dc: HDC,
        bitmap: HBITMAP,
        width: i32,
        height: i32,
        pixels: &mut [u8],
        info: &mut BITMAPINFO,
    ) -> i32 {
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = height;
        info.bmiHeader.biSizeImage = pixels.len() as u32;
        unsafe {
            GetDIBits(
                dc,
                bitmap,
                0,
                height as u32,
                pixels.as_mut_ptr().cast(),
                info,
                DIB_RGB_COLORS,
            )
        }
    }

    fn delete_dc(&self, dc: HDC) {
        unsafe {
            DeleteDC(dc);
        }
    }
}

impl ClipboardRead for SystemClipboardRead {
    fn read(&self, png_format: u32, want_files: bool) -> WinClipboardRead {
        read_clipboard_snapshot(png_format, want_files)
    }
}

impl ClipboardReadSpawner for ThreadClipboardReadSpawner {
    fn spawn(&self, task: Box<dyn FnOnce() + Send>) -> bool {
        std::thread::Builder::new()
            .name("deskhop-clipboard-read".to_owned())
            .spawn(task)
            .is_ok()
    }
}

impl MutexApi for SystemMutexApi {
    fn create(&self, name: &[u16]) -> (HANDLE, u32) {
        unsafe {
            SetLastError(0);
            let handle = CreateMutexW(ptr::null(), 1, name.as_ptr());
            (handle, GetLastError())
        }
    }

    fn release(&self, handle: HANDLE) {
        unsafe {
            ReleaseMutex(handle);
        }
    }

    fn close(&self, handle: HANDLE) {
        unsafe {
            CloseHandle(handle);
        }
    }
}

impl CursorSystemApi for SystemCursorSystemApi {
    fn open_input_desktop(&self) -> HANDLE {
        unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) }
    }

    fn close_desktop(&self, desktop: HANDLE) {
        unsafe {
            CloseDesktop(desktop);
        }
    }

    fn foreground_window(&self) -> HWND {
        unsafe { GetForegroundWindow() }
    }

    fn window_process_id(&self, window: HWND) -> u32 {
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(window, &mut pid);
        }
        pid
    }

    fn open_process(&self, pid: u32) -> (HANDLE, u32) {
        unsafe {
            SetLastError(0);
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            (process, GetLastError())
        }
    }

    fn process_name(&self, process: HANDLE) -> (bool, Vec<u16>) {
        let mut path = [0u16; 260];
        let mut path_len = path.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut path_len) != 0
        };
        (ok, path[..path_len as usize].to_vec())
    }

    fn close_handle(&self, handle: HANDLE) {
        unsafe {
            CloseHandle(handle);
        }
    }

    fn current_process(&self) -> HANDLE {
        unsafe { GetCurrentProcess() }
    }

    fn set_cursor(&self, x: i32, y: i32) -> (bool, u32) {
        unsafe {
            SetLastError(0);
            let ok = SetCursorPos(x, y) != 0;
            (ok, GetLastError())
        }
    }

    fn cursor_position(&self) -> (bool, i32, i32) {
        let mut point = POINT { x: 0, y: 0 };
        let ok = unsafe { GetCursorPos(&mut point) != 0 };
        (ok, point.x, point.y)
    }

    fn monitors(&self) -> (bool, Vec<MonitorSnapshot>) {
        let mut displays = DisplayList::default();
        let ok = unsafe {
            EnumDisplayMonitors(
                ptr::null_mut(),
                ptr::null(),
                Some(collect_monitor),
                (&mut displays as *mut DisplayList) as LPARAM,
            )
        } != 0;
        (
            ok,
            displays
                .monitors
                .into_iter()
                .map(|(handle, rect)| MonitorSnapshot {
                    handle: handle as usize,
                    rect,
                })
                .collect(),
        )
    }

    fn primary_monitor(&self) -> usize {
        unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) as usize }
    }

    fn open_process_token(&self, process: HANDLE) -> (HANDLE, u32) {
        let mut token = ptr::null_mut();
        unsafe {
            SetLastError(0);
            OpenProcessToken(process, TOKEN_QUERY, &mut token);
            (token, GetLastError())
        }
    }

    fn token_buffer_size(&self, token: HANDLE) -> u32 {
        let mut needed = 0u32;
        unsafe {
            GetTokenInformation(token, TokenIntegrityLevel, ptr::null_mut(), 0, &mut needed);
        }
        needed
    }

    fn token_integrity(&self, token: HANDLE, needed: u32) -> (bool, Vec<u8>) {
        let mut storage = vec![0u8; needed as usize];
        let mut written = needed;
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenIntegrityLevel,
                storage.as_mut_ptr().cast(),
                needed,
                &mut written,
            ) != 0
        };
        storage.truncate(written as usize);
        (ok, storage)
    }

    fn subauthority_count_pointer(&self, sid: PSID) -> *mut u8 {
        unsafe { GetSidSubAuthorityCount(sid) }
    }

    fn subauthority_pointer(&self, sid: PSID, index: u32) -> *mut u32 {
        unsafe { GetSidSubAuthority(sid, index) }
    }
}

impl DpapiApi for SystemDpapiApi {
    fn protect(&self, input: &CRYPT_INTEGER_BLOB) -> (i32, CRYPT_INTEGER_BLOB) {
        let mut output = CRYPT_INTEGER_BLOB::default();
        let ok = unsafe {
            CryptProtectData(
                input,
                w!("deskhopplus helper"),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        (ok, output)
    }

    fn unprotect(&self, input: &CRYPT_INTEGER_BLOB) -> (i32, CRYPT_INTEGER_BLOB) {
        let mut output = CRYPT_INTEGER_BLOB::default();
        let ok = unsafe {
            CryptUnprotectData(
                input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        (ok, output)
    }

    fn free(&self, pointer: *mut c_void) {
        unsafe {
            LocalFree(pointer.cast());
        }
    }
}

impl BcryptRandomApi for SystemRandomApi {
    fn generate(&self, output: &mut [u8], length: u32) -> bool {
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

impl CngApi for SystemCngApi {
    fn open_algorithm(&self) -> usize {
        let mut algorithm = ptr::null_mut();
        unsafe {
            BCryptOpenAlgorithmProvider(&mut algorithm, BCRYPT_AES_ALGORITHM, ptr::null(), 0);
        }
        algorithm as usize
    }

    fn set_gcm(&self, algorithm: usize) -> bool {
        let mode_len = 32u32;
        unsafe {
            BCryptSetProperty(
                algorithm as *mut c_void,
                BCRYPT_CHAINING_MODE,
                BCRYPT_CHAIN_MODE_GCM.cast(),
                mode_len,
                0,
            ) == STATUS_SUCCESS
        }
    }

    fn close_algorithm(&self, algorithm: usize) {
        unsafe {
            BCryptCloseAlgorithmProvider(algorithm as *mut c_void, 0);
        }
    }

    fn generate_key(&self, algorithm: usize, key: &[u8; 32]) -> usize {
        let mut handle = ptr::null_mut();
        unsafe {
            BCryptGenerateSymmetricKey(
                algorithm as *mut c_void,
                &mut handle,
                ptr::null_mut(),
                0,
                key.as_ptr(),
                key.len() as u32,
                0,
            );
        }
        handle as usize
    }

    fn destroy_key(&self, key: usize) {
        unsafe {
            BCryptDestroyKey(key as *mut c_void);
        }
    }

    fn encrypt(
        &self,
        key: usize,
        nonce: &[u8; 12],
        aad: &[u8],
        plaintext: &[u8],
        ciphertext: &mut [u8],
        tag: &mut [u8; 16],
    ) -> (bool, usize) {
        let mut info = authenticated_mode_info(nonce, aad, tag);
        let mut written = 0u32;
        let status = unsafe {
            BCryptEncrypt(
                key as *mut c_void,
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
        (status == STATUS_SUCCESS, written as usize)
    }

    fn decrypt(
        &self,
        key: usize,
        nonce: &[u8; 12],
        aad: &[u8],
        ciphertext: &[u8],
        tag: &[u8; 16],
        plaintext: &mut [u8],
    ) -> (bool, usize) {
        let mut tag_copy = *tag;
        let mut info = authenticated_mode_info(nonce, aad, &mut tag_copy);
        let mut written = 0u32;
        let status = unsafe {
            BCryptDecrypt(
                key as *mut c_void,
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
        (status == STATUS_SUCCESS, written as usize)
    }
}

impl HidSystemApi for SystemHidApi {
    fn open_set(&self) -> (HDEVINFO, u32) {
        let set = unsafe {
            SetupDiGetClassDevsW(
                &GUID_DEVINTERFACE_HID,
                ptr::null(),
                ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            )
        };
        (set, unsafe { GetLastError() })
    }

    fn close_set(&self, set: HDEVINFO) {
        unsafe {
            SetupDiDestroyDeviceInfoList(set);
        }
    }

    fn enumerate_interface(
        &self,
        set: HDEVINFO,
        member: u32,
        interface: *mut SP_DEVICE_INTERFACE_DATA,
    ) -> bool {
        unsafe {
            SetupDiEnumDeviceInterfaces(set, ptr::null(), &GUID_DEVINTERFACE_HID, member, interface)
                != 0
        }
    }

    fn detail_size(&self, set: HDEVINFO, interface: &SP_DEVICE_INTERFACE_DATA) -> u32 {
        let mut needed = 0u32;
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                set,
                interface,
                ptr::null_mut(),
                0,
                &mut needed,
                ptr::null_mut(),
            );
        }
        needed
    }

    fn interface_detail(
        &self,
        set: HDEVINFO,
        interface: &SP_DEVICE_INTERFACE_DATA,
        detail: *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W,
        needed: u32,
    ) -> bool {
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                set,
                interface,
                detail,
                needed,
                ptr::null_mut(),
                ptr::null_mut(),
            ) != 0
        }
    }

    fn create_file(&self, path: &str, access: u32, share: u32, flags: u32) -> (HANDLE, u32) {
        let path = wide_with_nul(path);
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                access,
                share,
                ptr::null(),
                OPEN_EXISTING,
                flags,
                ptr::null_mut(),
            )
        };
        (handle, unsafe { GetLastError() })
    }

    fn close_handle(&self, handle: HANDLE) {
        unsafe {
            CloseHandle(handle);
        }
    }

    fn attributes(&self, handle: HANDLE) -> (bool, u16, u16) {
        let mut attributes = HIDD_ATTRIBUTES {
            Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
            ..HIDD_ATTRIBUTES::default()
        };
        let ok = unsafe { HidD_GetAttributes(handle, &mut attributes) != 0 };
        (ok, attributes.VendorID, attributes.ProductID)
    }

    fn get_preparsed(&self, handle: HANDLE, output: *mut PHIDP_PREPARSED_DATA) -> bool {
        unsafe { HidD_GetPreparsedData(handle, output) != 0 }
    }

    fn get_caps(&self, preparsed: PHIDP_PREPARSED_DATA, output: *mut HIDP_CAPS) -> bool {
        unsafe { HidP_GetCaps(preparsed, output) == HIDP_STATUS_SUCCESS }
    }

    fn free_preparsed(&self, preparsed: PHIDP_PREPARSED_DATA) {
        unsafe {
            HidD_FreePreparsedData(preparsed);
        }
    }

    fn serial(&self, handle: HANDLE) -> Vec<u16> {
        let mut serial = [0u16; 256];
        unsafe {
            HidD_GetSerialNumberString(
                handle,
                serial.as_mut_ptr().cast(),
                (serial.len() * std::mem::size_of::<u16>()) as u32,
            );
        }
        unsafe { wide_slice_to_string(serial.as_ptr(), serial.len()) }
            .encode_utf16()
            .collect()
    }

    fn set_input_buffers(&self, handle: HANDLE, count: u32) -> (bool, u32) {
        let ok = unsafe { HidD_SetNumInputBuffers(handle, count) != 0 };
        (ok, unsafe { GetLastError() })
    }

    fn create_event(&self) -> (HANDLE, u32) {
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        (event, unsafe { GetLastError() })
    }

    fn reset_event(&self, event: HANDLE) -> bool {
        unsafe { ResetEvent(event) != 0 }
    }

    fn read_file(
        &self,
        handle: HANDLE,
        buffer: &mut [u8],
        overlapped: *mut OVERLAPPED,
    ) -> (bool, u32) {
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                handle,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                &mut read,
                overlapped,
            ) != 0
        };
        (ok, unsafe { GetLastError() })
    }

    fn wait_event(&self, event: HANDLE, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(event, timeout_ms) == WAIT_OBJECT_0 }
    }

    fn overlapped_result(
        &self,
        handle: HANDLE,
        overlapped: &mut OVERLAPPED,
        wait: bool,
    ) -> (bool, u32, u32) {
        let mut read = 0u32;
        let ok =
            unsafe { GetOverlappedResult(handle, overlapped, &mut read, i32::from(wait)) != 0 };
        (ok, read, unsafe { GetLastError() })
    }

    fn cancel_io(&self, handle: HANDLE, overlapped: &OVERLAPPED) {
        unsafe {
            CancelIoEx(handle, overlapped);
        }
    }

    fn write_file(
        &self,
        handle: HANDLE,
        bytes: &[u8],
        overlapped: &mut OVERLAPPED,
    ) -> (bool, u32, u32) {
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                handle,
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut written,
                overlapped,
            ) != 0
        };
        (ok, unsafe { GetLastError() }, written)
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
    clipboard: Rc<dyn ClipboardApi>,
    memory: Rc<RefCell<Box<dyn GlobalMemoryApi>>>,
    reader: Arc<dyn ClipboardRead>,
    spawner: Rc<dyn ClipboardReadSpawner>,
    log: ClipboardLog,
    pending_read: Option<Receiver<WinClipboardRead>>,
    virtual_clipboard: Rc<dyn VirtualClipboardApi>,
    published_virtual: Option<PublishedVirtualFiles>,
}

struct PublishedVirtualFiles {
    files: VirtualFileSet,
    publication: Box<dyn PublishedVirtualClipboard>,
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
        let clipboard: Rc<dyn ClipboardApi> = Rc::new(SystemClipboardApi);
        Self::with_platform(
            window,
            clipboard,
            Rc::new(RefCell::new(Box::new(SystemGlobalMemoryApi))),
            Arc::new(SystemClipboardRead),
            Rc::new(ThreadClipboardReadSpawner),
            Rc::new(SystemVirtualClipboardApi),
            log,
        )
    }

    fn with_platform<F>(
        window: HWND,
        clipboard: Rc<dyn ClipboardApi>,
        memory: Rc<RefCell<Box<dyn GlobalMemoryApi>>>,
        reader: Arc<dyn ClipboardRead>,
        spawner: Rc<dyn ClipboardReadSpawner>,
        virtual_clipboard: Rc<dyn VirtualClipboardApi>,
        log: F,
    ) -> Self
    where
        F: FnMut(&str) + 'static,
    {
        let png_format = clipboard.register_png_format();
        Self {
            window,
            png_format,
            clipboard,
            memory,
            reader,
            spawner,
            log: Rc::new(RefCell::new(Box::new(log))),
            pending_read: None,
            virtual_clipboard,
            published_virtual: None,
        }
    }

    pub(crate) fn log(&self, message: &str) {
        (self.log.borrow_mut())(message);
    }

    fn open_for_write(&self) -> bool {
        match open_with_retry_with(self.clipboard.as_ref(), self.window) {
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
        self.finish_read_with(read, read_offered)
    }

    fn finish_read_with<F>(&self, read: WinClipboardRead, mut read_file: F) -> ClipboardCopy
    where
        F: FnMut(&std::path::Path, u64, &mut Vec<u8>) -> FileReadResult + 'static,
    {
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
                let result = read_file(path, file.size, payload);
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
        utf8_to_wide(utf8)
            .and_then(|wide| global_from_wide_with(&mut **self.memory.borrow_mut(), &wide))
    }

    fn write_bundle_text_block(&self, utf8: &[u8]) -> Option<HGLOBAL> {
        if utf8.is_empty() {
            None
        } else {
            self.write_text_block(utf8)
        }
    }

    fn retire_stale_virtual(&mut self) {
        let stale = self
            .published_virtual
            .as_ref()
            .is_some_and(|published| !published.publication.is_current());
        if stale {
            self.retire_virtual();
        }
    }

    fn retire_virtual(&mut self) {
        if let Some(published) = self.published_virtual.take() {
            published.files.retire();
        }
    }

    fn clear_virtual_on_shutdown(&mut self) {
        self.retire_stale_virtual();
        let Some(published) = self.published_virtual.take() else {
            return;
        };
        published.files.retire();
        let mut delay = 10u32;
        for attempt in 1..=5 {
            if !published.publication.is_current() {
                return;
            }
            if published.publication.clear() {
                return;
            }
            if attempt < 5 {
                self.clipboard.sleep(delay);
                delay *= 2;
            }
        }
        self.log("the clipboard still owned retired virtual files after 5 clear attempts");
    }
}

impl Drop for WinClipboard {
    fn drop(&mut self) {
        self.clear_virtual_on_shutdown();
    }
}

fn read_clipboard_snapshot(png_format: u32, want_files: bool) -> WinClipboardRead {
    read_clipboard_snapshot_with(
        &SystemClipboardApi,
        &mut SystemGlobalMemoryApi,
        &SystemBitmapApi,
        png_format,
        want_files,
    )
}

fn read_clipboard_snapshot_with(
    clipboard: &dyn ClipboardApi,
    memory: &mut dyn GlobalMemoryApi,
    bitmap: &dyn BitmapApi,
    png_format: u32,
    want_files: bool,
) -> WinClipboardRead {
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
    let preliminary =
        query_snapshot_formats(png_format, want_files, |format| clipboard.available(format));
    if preliminary.is_empty() {
        return read;
    }

    let Some((attempt, formats)) = open_and_query_snapshot_formats(
        png_format,
        want_files,
        || open_with_retry_with(clipboard, ptr::null_mut()),
        |format| clipboard.available(format),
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

    read.sequence = clipboard.sequence_number();
    read.owner = clipboard.owner();
    if !formats.has_text && !formats.has_image && !formats.has_files {
        clipboard.close();
        return read;
    }
    if formats.has_files {
        read.files = read_clipboard_files_with(clipboard, &mut read.notes);
    }
    let entries: Vec<_> = read.files.iter().map(|file| file.entry.clone()).collect();
    let files_win = !entries.is_empty() && !(formats.has_image && all_files_are_images(&entries));
    if !files_win {
        if let Some((image, format)) =
            read_clipboard_image_with(clipboard, memory, bitmap, png_format, formats.image_format)
        {
            read.image = image;
            read.notes.push(format!("captured image from {format}"));
        }
        if formats.has_text
            && let Some(text) = read_unicode_text_with(memory, clipboard.data(FORMAT_TEXT))
        {
            read.text = text;
        }
    }
    clipboard.close();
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

fn read_clipboard_files_with(
    clipboard: &dyn ClipboardApi,
    notes: &mut Vec<String>,
) -> Vec<WinClipboardFile> {
    let drop = clipboard.data(FORMAT_HDROP);
    if drop.is_null() {
        return Vec::new();
    }
    let count = clipboard.drop_count(drop);
    let mut readable = Vec::new();
    let mut skipped = 0u32;
    for index in 0..count {
        let length = clipboard.drop_length(drop, index);
        if length == 0 {
            skipped += 1;
            continue;
        }
        let mut path_buffer = vec![0u16; length + 1];
        let written = clipboard.drop_path(drop, index, &mut path_buffer);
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
        let name = clipboard_file_name(&path);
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

fn read_clipboard_image_with(
    clipboard: &dyn ClipboardApi,
    memory: &mut dyn GlobalMemoryApi,
    bitmap: &dyn BitmapApi,
    png_format: u32,
    format: ImageFormat,
) -> Option<(Vec<u8>, &'static str)> {
    match format {
        ImageFormat::Png => {
            let bytes = global_bytes_with(memory, clipboard.data(png_format));
            (!bytes.is_empty()).then_some((bytes, "registered PNG"))
        }
        ImageFormat::DibV5 => {
            let bytes = global_bytes_with(memory, clipboard.data(FORMAT_DIBV5));
            dib_to_png(&bytes).map(|png| (png, "CF_DIBV5"))
        }
        ImageFormat::Dib => {
            let bytes = global_bytes_with(memory, clipboard.data(FORMAT_DIB));
            dib_to_png(&bytes).map(|png| (png, "CF_DIB"))
        }
        ImageFormat::Bitmap => bitmap_to_png_with(clipboard.data(FORMAT_BITMAP) as HBITMAP, bitmap)
            .map(|png| (png, "CF_BITMAP")),
        ImageFormat::None => None,
    }
}

fn clipboard_file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

impl NativeClipboard for WinClipboard {
    fn sequence_number(&mut self) -> u32 {
        self.retire_stale_virtual();
        self.clipboard.sequence_number()
    }

    fn owner_token(&mut self) -> usize {
        self.retire_stale_virtual();
        self.clipboard.owner()
    }

    fn helper_token(&self) -> usize {
        self.window as usize
    }

    fn slow_read_owner(&self) -> String {
        clipboard_owner_name()
    }

    fn read_snapshot(&mut self, want_files: bool) -> ClipboardCopy {
        self.retire_stale_virtual();
        let read = self.reader.read(self.png_format, want_files);
        self.finish_read(read)
    }

    fn begin_read(&mut self, want_files: bool) -> Option<ClipboardCopy> {
        self.retire_stale_virtual();
        let (sender, receiver) = mpsc::channel();
        let png_format = self.png_format;
        let window = self.window as usize;
        let reader = Arc::clone(&self.reader);
        let spawned = self.spawner.spawn(Box::new(move || {
            let com = WindowsThreadCom;
            let _guard = ComGuard::new(&com);
            let read = reader.read(png_format, want_files);
            if sender.send(read).is_ok() {
                unsafe {
                    PostMessageW(window as HWND, CLIPBOARD_READ_DONE_MESSAGE, 0, 0);
                }
            }
        }));
        if spawned {
            self.pending_read = Some(receiver);
            None
        } else {
            self.log("a clipboard read thread could not start; reading inline");
            Some(self.read_snapshot(want_files))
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
            free_global_with(&mut **self.memory.borrow_mut(), block);
            self.log("the content arrived but the clipboard would not open; it was not written");
            return ClipboardWriteResult::rejected();
        }
        self.clipboard.empty();
        self.retire_virtual();
        let wrote = self.clipboard.set_data(FORMAT_TEXT, block);
        if !wrote {
            free_global_with(&mut **self.memory.borrow_mut(), block);
        }
        let result = if wrote {
            ClipboardWriteResult::accepted(self.clipboard.sequence_number())
        } else {
            ClipboardWriteResult::rejected()
        };
        self.clipboard.close();
        if !wrote {
            self.log("the clipboard refused an arriving payload; it is now empty");
        }
        result
    }

    fn write_image(&mut self, png: &[u8], expected_sequence: Option<u32>) -> ClipboardWriteResult {
        let representations = clipboard_image_representations(png);
        let png_block = (self.png_format != 0)
            .then(|| global_from_bytes_with(&mut **self.memory.borrow_mut(), &representations.png))
            .flatten();
        let dibv5_block =
            global_from_bytes_with(&mut **self.memory.borrow_mut(), &representations.dibv5);
        let dib_block =
            global_from_bytes_with(&mut **self.memory.borrow_mut(), &representations.dib);
        if png_block.is_none() || dibv5_block.is_none() || dib_block.is_none() {
            if let Some(block) = png_block {
                free_global_with(&mut **self.memory.borrow_mut(), block);
            }
            if let Some(block) = dibv5_block {
                free_global_with(&mut **self.memory.borrow_mut(), block);
            }
            if let Some(block) = dib_block {
                free_global_with(&mut **self.memory.borrow_mut(), block);
            }
            self.log(
                "an arriving image could not build PNG, CF_DIBV5, and CF_DIB; nothing was written",
            );
            return ClipboardWriteResult::rejected();
        }
        if !self.open_for_write() {
            free_global_with(
                &mut **self.memory.borrow_mut(),
                png_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                dibv5_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                dib_block.unwrap_or(ptr::null_mut()),
            );
            self.log("the image arrived but the clipboard would not open; it was not written");
            return ClipboardWriteResult::rejected();
        }
        if expected_sequence.is_some_and(|expected| expected != self.clipboard.sequence_number()) {
            self.clipboard.close();
            free_global_with(
                &mut **self.memory.borrow_mut(),
                png_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                dibv5_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                dib_block.unwrap_or(ptr::null_mut()),
            );
            self.log("a prefetched image was discarded because a newer Windows copy exists");
            return ClipboardWriteResult::rejected();
        }

        self.clipboard.empty();
        self.retire_virtual();
        let png_block = png_block.unwrap();
        let png_written = self.clipboard.set_data(self.png_format, png_block);
        if !png_written {
            free_global_with(&mut **self.memory.borrow_mut(), png_block);
        }
        let dibv5_written = if png_written {
            let block = dibv5_block.unwrap();
            let written = self.clipboard.set_data(FORMAT_DIBV5, block);
            if !written {
                free_global_with(&mut **self.memory.borrow_mut(), block);
            }
            written
        } else {
            free_global_with(&mut **self.memory.borrow_mut(), dibv5_block.unwrap());
            false
        };
        let dib_written = if png_written {
            let block = dib_block.unwrap();
            let written = self.clipboard.set_data(FORMAT_DIB, block);
            if !written {
                free_global_with(&mut **self.memory.borrow_mut(), block);
            }
            written
        } else {
            free_global_with(&mut **self.memory.borrow_mut(), dib_block.unwrap());
            false
        };
        let result = if png_written {
            let sequence = self.clipboard.sequence_number();
            if dibv5_written && dib_written {
                ClipboardWriteResult::accepted(sequence)
            } else {
                ClipboardWriteResult::partial(sequence)
            }
        } else {
            ClipboardWriteResult::rejected()
        };
        self.clipboard.close();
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
            .then(|| global_from_bytes_with(&mut **self.memory.borrow_mut(), &representations.png))
            .flatten();
        let dibv5_block =
            global_from_bytes_with(&mut **self.memory.borrow_mut(), &representations.dibv5);
        let dib_block =
            global_from_bytes_with(&mut **self.memory.borrow_mut(), &representations.dib);
        if png_block.is_none() || dibv5_block.is_none() || dib_block.is_none() {
            free_global_with(
                &mut **self.memory.borrow_mut(),
                text_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                png_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                dibv5_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                dib_block.unwrap_or(ptr::null_mut()),
            );
            self.log(
                "an arriving bundle's picture could not build PNG, CF_DIBV5, and CF_DIB; its text is written alone",
            );
            return self.write_text(utf8);
        }
        if text_block.is_none() {
            free_global_with(
                &mut **self.memory.borrow_mut(),
                png_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                dibv5_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                dib_block.unwrap_or(ptr::null_mut()),
            );
            self.log(
                "an arriving bundle's text would not convert to wide text; its picture is written alone",
            );
            return self.write_image(png, None);
        }
        if !self.open_for_write() {
            free_global_with(
                &mut **self.memory.borrow_mut(),
                text_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                png_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                dibv5_block.unwrap_or(ptr::null_mut()),
            );
            free_global_with(
                &mut **self.memory.borrow_mut(),
                dib_block.unwrap_or(ptr::null_mut()),
            );
            self.log("a bundle arrived but the clipboard would not open; it was not written");
            return ClipboardWriteResult::rejected();
        }

        self.clipboard.empty();
        self.retire_virtual();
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
            let result = self.clipboard.set_data(format, block);
            if result {
                blocks[index] = ptr::null_mut();
            } else {
                free_global_with(&mut **self.memory.borrow_mut(), block);
            }
            written[index] = result;
        }
        let sequence = self.clipboard.sequence_number();
        let result = if written.into_iter().any(|written| written) {
            ClipboardWriteResult::accepted(sequence)
        } else {
            ClipboardWriteResult::partial(sequence)
        };
        self.clipboard.close();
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
        let block = match global_from_paths_with(&mut **self.memory.borrow_mut(), paths) {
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
            free_global_with(&mut **self.memory.borrow_mut(), block);
            return ClipboardWriteResult::rejected();
        }
        self.clipboard.empty();
        self.retire_virtual();
        let wrote = self.clipboard.set_data(FORMAT_HDROP, block);
        if !wrote {
            free_global_with(&mut **self.memory.borrow_mut(), block);
        }
        let sequence = self.clipboard.sequence_number();
        let result = if wrote {
            ClipboardWriteResult::accepted(sequence)
        } else {
            ClipboardWriteResult::partial(sequence)
        };
        self.clipboard.close();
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

    fn write_virtual_files(&mut self, files: &VirtualFileSet) -> ClipboardWriteResult {
        self.retire_stale_virtual();
        let Some(publication) = self.virtual_clipboard.publish(files) else {
            self.log("the virtual file clipboard could not be published through OLE");
            return ClipboardWriteResult::fallback_required();
        };
        self.retire_virtual();
        self.published_virtual = Some(PublishedVirtualFiles {
            files: files.clone(),
            publication,
        });
        let sequence = self.clipboard.sequence_number();
        self.log(&format!(
            "{} virtual file(s) published; they remain available for repeated pastes until the clipboard changes",
            files.files().len()
        ));
        ClipboardWriteResult::accepted(sequence)
    }

    fn shutdown(&mut self) {
        self.clear_virtual_on_shutdown();
    }
}

fn open_with_retry_with(clipboard: &dyn ClipboardApi, window: HWND) -> Option<u32> {
    let mut delay = 10u32;
    for attempt in 1..=5 {
        if clipboard.open(window) {
            return Some(attempt);
        }
        if attempt < 5 {
            clipboard.sleep(delay);
            delay *= 2;
        }
    }
    None
}

fn global_bytes_with(api: &mut dyn GlobalMemoryApi, handle: HANDLE) -> Vec<u8> {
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

fn global_from_bytes_with(api: &mut dyn GlobalMemoryApi, bytes: &[u8]) -> Option<HGLOBAL> {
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

fn wide_bytes_len(length: usize) -> Option<usize> {
    length
        .checked_add(1)?
        .checked_mul(std::mem::size_of::<u16>())
}

fn global_from_wide_with(api: &mut dyn GlobalMemoryApi, wide: &[u16]) -> Option<HGLOBAL> {
    wide_bytes_len(wide.len()).and_then(|bytes_len| {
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
    })
}

fn path_payload_len(wide_len: usize) -> Option<usize> {
    let wide_bytes = wide_len.checked_mul(std::mem::size_of::<u16>())?;
    let header_bytes = std::mem::size_of::<u32>() * 5;
    header_bytes.checked_add(wide_bytes)
}

fn global_from_paths_with(api: &mut dyn GlobalMemoryApi, paths: &[PathBuf]) -> Option<HGLOBAL> {
    let mut wide: Vec<u16> = Vec::new();
    for path in paths {
        wide.extend(path.as_os_str().encode_wide());
        wide.push(0);
    }
    wide.push(0);
    path_payload_len(wide.len()).and_then(|bytes_len| {
        let mut bytes = vec![0u8; bytes_len];
        bytes[0..4].copy_from_slice(&20u32.to_ne_bytes());
        bytes[16..20].copy_from_slice(&1u32.to_ne_bytes());
        for (index, character) in wide.into_iter().enumerate() {
            bytes[20 + index * 2..22 + index * 2].copy_from_slice(&character.to_ne_bytes());
        }
        global_from_bytes_with(api, &bytes)
    })
}

fn free_global_with(api: &mut dyn GlobalMemoryApi, block: HGLOBAL) {
    if !block.is_null() {
        api.free(block);
    }
}

fn checked_utf8_length(length: usize) -> Option<i32> {
    i32::try_from(length).ok()
}

fn utf8_to_wide(utf8: &[u8]) -> Option<Vec<u16>> {
    utf8_to_wide_with(utf8, |length, output, capacity| unsafe {
        MultiByteToWideChar(CP_UTF8, 0, utf8.as_ptr(), length, output, capacity)
    })
}

fn utf8_to_wide_with<F>(utf8: &[u8], mut convert: F) -> Option<Vec<u16>>
where
    F: FnMut(i32, *mut u16, i32) -> i32,
{
    if utf8.is_empty() {
        return Some(Vec::new());
    }
    checked_utf8_length(utf8.len()).and_then(|length| {
        let needed = convert(length, ptr::null_mut(), 0);
        if needed <= 0 {
            return None;
        }
        let mut wide = vec![0u16; needed as usize];
        let written = convert(length, wide.as_mut_ptr(), needed);
        (written == needed).then_some(wide)
    })
}

fn read_unicode_text_with(api: &mut dyn GlobalMemoryApi, handle: HANDLE) -> Option<Vec<u8>> {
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

fn bitmap_to_png_with(bitmap: HBITMAP, api: &dyn BitmapApi) -> Option<Vec<u8>> {
    if bitmap.is_null() {
        return None;
    }
    let (width, height) = api.dimensions(bitmap);
    if width <= 0 || height <= 0 {
        return None;
    }
    let image_bytes = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height).ok().and_then(|height| {
                width
                    .checked_mul(4)
                    .and_then(|stride| stride.checked_mul(height))
            })
        })
        .unwrap_or(usize::MAX);
    let dc = api.create_compatible_dc();
    if dc.is_null() {
        return None;
    }
    let mut pixels = Vec::new();
    if pixels.try_reserve_exact(image_bytes).is_err() {
        api.delete_dc(dc);
        return None;
    }
    pixels.resize(image_bytes, 0);
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let lines = api.dibits(dc, bitmap, width, height, &mut pixels, &mut info);
    api.delete_dc(dc);
    if lines != height {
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
    api: Rc<dyn MutexApi>,
}

impl Default for NamedMutexLock {
    fn default() -> Self {
        Self::with_api(Rc::new(SystemMutexApi))
    }
}

impl NamedMutexLock {
    fn with_api(api: Rc<dyn MutexApi>) -> Self {
        Self {
            handle: ptr::null_mut(),
            owned: false,
            api,
        }
    }
}

impl InstanceLock for NamedMutexLock {
    fn try_acquire(&mut self, name: &str) -> Result<bool, String> {
        if self.owned {
            return Ok(false);
        }
        let name = wide_with_nul(name);
        let (handle, error) = self.api.create(&name);
        if handle.is_null() {
            return Err(format!("CreateMutexW failed with Win32 error {error}"));
        }
        if error == ERROR_ALREADY_EXISTS {
            self.api.close(handle);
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
        if self.owned {
            self.api.release(self.handle);
        }
        self.api.close(self.handle);
        self.handle = ptr::null_mut();
        self.owned = false;
    }
}

impl Drop for NamedMutexLock {
    fn drop(&mut self) {
        self.release();
    }
}

pub struct WindowsCursorPlatform {
    api: Rc<dyn CursorSystemApi>,
}

impl Default for WindowsCursorPlatform {
    fn default() -> Self {
        Self::with_api(Rc::new(SystemCursorSystemApi))
    }
}

impl WindowsCursorPlatform {
    fn with_api(api: Rc<dyn CursorSystemApi>) -> Self {
        Self { api }
    }
}

impl CursorPlatform for WindowsCursorPlatform {
    fn secure_desktop_active(&mut self) -> bool {
        secure_desktop_active_with(self.api.as_ref())
    }

    fn foreground_is_higher_integrity(&mut self, detail: &mut String) -> bool {
        foreground_is_higher_integrity_with(self.api.as_ref(), detail)
    }

    fn set_cursor_and_verify(&mut self, x: i32, y: i32, failure_detail: &mut String) -> bool {
        set_cursor_and_verify_with(self.api.as_ref(), x, y, failure_detail)
    }

    fn display_snapshot(
        &mut self,
        rects: &mut Vec<DhDisplayRect>,
        primary_index: &mut usize,
    ) -> bool {
        display_snapshot_with(self.api.as_ref(), rects, primary_index)
    }

    fn cursor_position(&mut self) -> Option<(i32, i32)> {
        cursor_position_with(self.api.as_ref())
    }
}

fn secure_desktop_active_with(api: &dyn CursorSystemApi) -> bool {
    let desktop = api.open_input_desktop();
    if desktop.is_null() {
        return true;
    }
    api.close_desktop(desktop);
    false
}

fn foreground_is_higher_integrity_with(api: &dyn CursorSystemApi, detail: &mut String) -> bool {
    let foreground = api.foreground_window();
    if foreground.is_null() {
        return false;
    }
    let pid = api.window_process_id(foreground);
    *detail = format!("pid={pid}");
    let (process, error) = api.open_process(pid);
    if process.is_null() {
        detail.push_str(&format!(" not readable (error {error})"));
        return true;
    }

    let (named, path) = api.process_name(process);
    if named {
        let path = String::from_utf16_lossy(&path);
        let name = path.rsplit('\\').next().unwrap_or(&path);
        detail.push(' ');
        detail.push_str(name);
    }
    let foreground_integrity = process_integrity_with(api, process);
    api.close_handle(process);
    let own_integrity = process_integrity_with(api, api.current_process());
    detail.push_str(&format!(
        " integrity=0x{foreground_integrity:x} own=0x{own_integrity:x}"
    ));
    foreground_integrity == 0 || own_integrity == 0 || foreground_integrity > own_integrity
}

fn set_cursor_and_verify_with(
    api: &dyn CursorSystemApi,
    x: i32,
    y: i32,
    failure_detail: &mut String,
) -> bool {
    let (set, error) = api.set_cursor(x, y);
    if !set {
        *failure_detail = format!("was refused (error {error})");
        return false;
    }
    let (read, actual_x, actual_y) = api.cursor_position();
    if !read || actual_x != x || actual_y != y {
        *failure_detail = "was clamped or did not reach the requested position".to_owned();
        return false;
    }
    true
}

fn display_snapshot_with(
    api: &dyn CursorSystemApi,
    rects: &mut Vec<DhDisplayRect>,
    primary_index: &mut usize,
) -> bool {
    let (enumerated, monitors) = api.monitors();
    if !enumerated || monitors.is_empty() {
        return false;
    }
    let primary = api.primary_monitor();
    *primary_index = monitors
        .iter()
        .position(|monitor| monitor.handle == primary)
        .unwrap_or(0);
    rects.clear();
    rects.extend(monitors.into_iter().map(|monitor| monitor.rect));
    true
}

fn cursor_position_with(api: &dyn CursorSystemApi) -> Option<(i32, i32)> {
    let (available, x, y) = api.cursor_position();
    available.then_some((x, y))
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

fn process_integrity_with(api: &dyn CursorSystemApi, process: HANDLE) -> u32 {
    let (token, _error) = api.open_process_token(process);
    if token.is_null() {
        return 0;
    }
    let needed = api.token_buffer_size(token);
    let integrity = if needed == 0 {
        0
    } else {
        let (read, storage) = api.token_integrity(token, needed);
        if read {
            integrity_from_token_storage(api, &storage)
        } else {
            0
        }
    };
    api.close_handle(token);
    integrity
}

fn integrity_from_token_storage(api: &dyn CursorSystemApi, storage: &[u8]) -> u32 {
    if storage.len() < std::mem::size_of::<TOKEN_MANDATORY_LABEL>() {
        return 0;
    }
    let label = unsafe { ptr::read_unaligned(storage.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()) };
    let sid = label.Label.Sid;
    if sid.is_null() {
        return 0;
    }
    let count_pointer = api.subauthority_count_pointer(sid);
    if count_pointer.is_null() {
        return 0;
    }
    let count = unsafe { *count_pointer };
    if count == 0 {
        return 0;
    }
    let rid = api.subauthority_pointer(sid, u32::from(count - 1));
    if rid.is_null() { 0 } else { unsafe { *rid } }
}

impl Protection for DpapiProtection {
    fn protect(&mut self, plain: &[u8]) -> Option<Vec<u8>> {
        protect_data_with(&SystemDpapiApi, plain, u32::try_from(plain.len()).ok())
    }

    fn unprotect(&mut self, blob: &[u8]) -> Option<Vec<u8>> {
        unprotect_data_with(&SystemDpapiApi, blob, u32::try_from(blob.len()).ok())
    }
}

fn protect_data_with(api: &dyn DpapiApi, plain: &[u8], length: Option<u32>) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: length?,
        pbData: plain.as_ptr().cast_mut(),
    };
    let (ok, output) = api.protect(&input);
    if ok == 0 || output.pbData.is_null() {
        return None;
    }
    let result =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    api.free(output.pbData.cast());
    Some(result)
}

fn unprotect_data_with(api: &dyn DpapiApi, blob: &[u8], length: Option<u32>) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: length?,
        pbData: blob.as_ptr().cast_mut(),
    };
    let (ok, output) = api.unprotect(&input);
    if ok == 0 || output.pbData.is_null() {
        return None;
    }
    let result =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    secure_zero(unsafe { std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize) });
    api.free(output.pbData.cast());
    Some(result)
}

pub struct BcryptRandom;

impl RandomSource for BcryptRandom {
    fn fill(&mut self, output: &mut [u8]) -> bool {
        random_fill_with(&SystemRandomApi, output, u32::try_from(output.len()).ok())
    }
}

fn random_fill_with(api: &dyn BcryptRandomApi, output: &mut [u8], length: Option<u32>) -> bool {
    let Some(length) = length else {
        return false;
    };
    api.generate(output, length)
}

pub struct CngAeadProvider {
    algorithm: usize,
    api: Rc<dyn CngApi>,
}

impl CngAeadProvider {
    pub fn new() -> Option<Self> {
        Self::with_api(Rc::new(SystemCngApi))
    }

    fn with_api(api: Rc<dyn CngApi>) -> Option<Self> {
        let algorithm = api.open_algorithm();
        if algorithm == 0 {
            return None;
        }
        if !api.set_gcm(algorithm) {
            api.close_algorithm(algorithm);
            return None;
        }
        Some(Self { algorithm, api })
    }

    fn with_key(&self, key: &[u8; 32]) -> Option<usize> {
        let handle = self.api.generate_key(self.algorithm, key);
        (handle != 0).then_some(handle)
    }
}

impl Drop for CngAeadProvider {
    fn drop(&mut self) {
        self.api.close_algorithm(self.algorithm);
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
        let (success, written) = self
            .api
            .encrypt(key, nonce, aad, plaintext, ciphertext, tag);
        self.api.destroy_key(key);
        success && written == plaintext.len()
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
        let (success, written) = self
            .api
            .decrypt(key, nonce, aad, ciphertext, tag, plaintext);
        self.api.destroy_key(key);
        if !success || written != ciphertext.len() {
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
    api: Rc<dyn HidSystemApi>,
    held: Rc<RefCell<HashMap<String, usize>>>,
}

impl Default for WinHidBackend {
    fn default() -> Self {
        Self::with_api(Rc::new(SystemHidApi))
    }
}

impl WinHidBackend {
    fn with_api(api: Rc<dyn HidSystemApi>) -> Self {
        Self {
            api,
            held: Rc::new(RefCell::new(HashMap::new())),
        }
    }
}

impl HidBackend for WinHidBackend {
    fn enumerate(&mut self) -> Result<Vec<HidInterface>, String> {
        let (set, error) = self.api.open_set();
        if set == -1 {
            return Err(win32_error_text("SetupDiGetClassDevsW", error));
        }

        let result = enumerate_interfaces(set, &self.held, self.api.as_ref());
        self.api.close_set(set);
        result
    }

    fn open(&mut self, interface: &HidInterface) -> Result<Box<dyn HidChannel>, String> {
        let (handle, error) = self.api.create_file(
            &interface.path,
            GENERIC_READ | GENERIC_WRITE,
            0,
            FILE_FLAG_OVERLAPPED,
        );
        if handle == INVALID_HANDLE_VALUE {
            return Err(hid_open_error(error));
        }

        let (event, error) = self.api.create_event();
        if event.is_null() {
            self.api.close_handle(handle);
            return Err(win32_error_text("could not create a read event", error));
        }
        let (deepened, error) = self.api.set_input_buffers(handle, 512);
        let open_warnings = (!deepened)
            .then(|| win32_error_text("could not deepen the input report buffer", error))
            .into_iter()
            .collect();
        self.held
            .borrow_mut()
            .insert(interface.path.clone(), handle as usize);
        Ok(Box::new(WinHidChannel {
            api: Rc::clone(&self.api),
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
    api: &dyn HidSystemApi,
) -> Result<Vec<HidInterface>, String> {
    let mut found = Vec::new();
    let mut member = 0u32;
    loop {
        let mut interface = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        if !api.enumerate_interface(set, member, &mut interface) {
            break;
        }
        member += 1;

        let needed = api.detail_size(set, &interface);
        if needed == 0 {
            continue;
        }
        let needed = needed as usize;
        let Some(mut storage) = interface_detail_storage(needed) else {
            continue;
        };
        let detail = storage
            .as_mut_ptr()
            .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        unsafe {
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        }
        if !api.interface_detail(set, &interface, detail, needed as u32) {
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
                let (handle, _) = api.create_file(&path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, 0);
                (handle, false)
            }
        };
        if probe == INVALID_HANDLE_VALUE {
            continue;
        }

        let interface = inspect_probe(probe, path, api);
        if !borrowed {
            api.close_handle(probe);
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

fn inspect_probe(probe: HANDLE, path: String, api: &dyn HidSystemApi) -> Option<HidInterface> {
    let (described, vendor_id, product_id) = api.attributes(probe);
    if !described {
        return None;
    }

    let mut preparsed: PHIDP_PREPARSED_DATA = 0;
    if !api.get_preparsed(probe, &mut preparsed) {
        return None;
    }
    let mut caps = HIDP_CAPS::default();
    let described = api.get_caps(preparsed, &mut caps);
    api.free_preparsed(preparsed);
    if !described {
        return None;
    }

    let serial = api.serial(probe);
    let serial = unsafe { wide_slice_to_string(serial.as_ptr(), serial.len()) };
    Some(HidInterface {
        path,
        serial,
        vendor_id,
        product_id,
        usage_page: caps.UsagePage,
        usage: caps.Usage,
        input_report_bytes: caps.InputReportByteLength,
        output_report_bytes: caps.OutputReportByteLength,
    })
}

struct WinHidChannel {
    api: Rc<dyn HidSystemApi>,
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
        self.api.reset_event(self.event);
        let (ok, error) = self
            .api
            .read_file(self.handle, &mut self.buffer, &mut self.overlapped);
        if ok || error == ERROR_IO_PENDING {
            self.read_pending = true;
            Ok(())
        } else {
            Err(win32_error_text("ReadFile", error))
        }
    }
}

impl HidChannel for WinHidChannel {
    fn take_open_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.open_warnings)
    }

    fn poll_report(&mut self, timeout_ms: u32) -> Result<Option<Vec<u8>>, String> {
        self.begin_read()?;
        if !self.api.wait_event(self.event, timeout_ms) {
            return Ok(None);
        }
        let (ok, read, error) =
            self.api
                .overlapped_result(self.handle, &mut self.overlapped, false);
        self.read_pending = false;
        if !ok {
            return Err(win32_error_text("GetOverlappedResult", error));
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
        let (event, event_error) = self.api.create_event();
        if event.is_null() {
            return Err(win32_error_text("CreateEventW", event_error));
        }
        let mut overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let (mut ok, mut error, mut written) =
            self.api.write_file(self.handle, &wire, &mut overlapped);
        if !ok && error == ERROR_IO_PENDING {
            if self.api.wait_event(event, timeout_ms) {
                (ok, written, error) =
                    self.api
                        .overlapped_result(self.handle, &mut overlapped, false);
            } else {
                self.api.cancel_io(self.handle, &overlapped);
                (_, written, error) =
                    self.api
                        .overlapped_result(self.handle, &mut overlapped, true);
                ok = false;
            }
        }
        let error = if !ok {
            Some(win32_error_text("WriteFile", error))
        } else if written as usize != wire.len() {
            Some(format!("WriteFile wrote {written} of {} bytes", wire.len()))
        } else {
            None
        };
        self.api.close_handle(event);
        error.map_or(Ok(()), Err)
    }

    fn wait_handle(&self) -> Option<usize> {
        Some(self.event as usize)
    }
}

impl Drop for WinHidChannel {
    fn drop(&mut self) {
        if self.read_pending {
            self.api.cancel_io(self.handle, &self.overlapped);
            self.api
                .overlapped_result(self.handle, &mut self.overlapped, true);
        }
        self.api.close_handle(self.event);
        self.api.close_handle(self.handle);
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
    clipboard_owner_name_with(unsafe { GetClipboardOwner() }, &SystemCursorSystemApi)
}

fn clipboard_owner_name_with(owner: HWND, api: &dyn CursorSystemApi) -> String {
    if owner.is_null() {
        return "no program (the clipboard has no owner)".to_owned();
    }
    let pid = api.window_process_id(owner);
    let (process, _error) = api.open_process(pid);
    if process.is_null() {
        return format!("pid {pid}");
    }
    let (named, path) = api.process_name(process);
    api.close_handle(process);
    if !named {
        return format!("pid {pid}");
    }
    let path = String::from_utf16_lossy(&path);
    path.rsplit('\\').next().unwrap_or(&path).to_owned()
}

unsafe fn wide_slice_to_string(ptr: *const u16, capacity: usize) -> String {
    let mut len = 0;
    while len < capacity && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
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
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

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
        fail_allocation_at: Option<usize>,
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
            if self.fail_allocation || self.fail_allocation_at == Some(self.allocation_sizes.len())
            {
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

    #[derive(Clone)]
    struct SharedGlobalMemoryApi(Rc<RefCell<FakeGlobalMemoryApi>>);

    impl GlobalMemoryApi for SharedGlobalMemoryApi {
        fn size(&mut self, handle: HANDLE) -> usize {
            self.0.borrow_mut().size(handle)
        }

        fn lock(&mut self, handle: HANDLE) -> *mut c_void {
            self.0.borrow_mut().lock(handle)
        }

        fn unlock(&mut self, handle: HANDLE) {
            self.0.borrow_mut().unlock(handle);
        }

        fn allocate(&mut self, bytes: usize) -> HGLOBAL {
            self.0.borrow_mut().allocate(bytes)
        }

        fn free(&mut self, handle: HGLOBAL) {
            self.0.borrow_mut().free(handle);
        }
    }

    #[derive(Default)]
    struct FakeClipboardState {
        png_format: u32,
        available: HashMap<u32, bool>,
        available_results: HashMap<u32, VecDeque<bool>>,
        availability_queries: Vec<u32>,
        data: HashMap<u32, HANDLE>,
        sequence: u32,
        owner: usize,
        open_results: VecDeque<bool>,
        set_results: VecDeque<bool>,
        sleeps: Vec<u32>,
        opens: Vec<(usize, usize)>,
        closes: usize,
        empties: usize,
        set_calls: Vec<(u32, usize)>,
        drop_items: Vec<FakeDropItem>,
    }

    struct FakeDropItem {
        path: Vec<u16>,
        length: Option<usize>,
        written: Option<usize>,
    }

    impl FakeDropItem {
        fn path(path: &str) -> Self {
            Self {
                path: path.encode_utf16().collect(),
                length: None,
                written: None,
            }
        }
    }

    #[derive(Clone)]
    struct FakeClipboardApi {
        state: Rc<RefCell<FakeClipboardState>>,
    }

    #[derive(Default)]
    struct FakeVirtualState {
        next_id: usize,
        current_id: Option<usize>,
        publish_results: VecDeque<bool>,
        current_results: VecDeque<bool>,
        clear_results: VecDeque<bool>,
        publications: Vec<VirtualFileSet>,
        publish_attempts: usize,
        current_queries: usize,
        clear_attempts: usize,
    }

    #[derive(Clone)]
    struct FakeVirtualClipboardApi {
        state: Rc<RefCell<FakeVirtualState>>,
    }

    impl FakeVirtualClipboardApi {
        fn create() -> (Rc<dyn VirtualClipboardApi>, Rc<RefCell<FakeVirtualState>>) {
            let state = Rc::new(RefCell::new(FakeVirtualState::default()));
            (
                Rc::new(Self {
                    state: Rc::clone(&state),
                }),
                state,
            )
        }
    }

    impl VirtualClipboardApi for FakeVirtualClipboardApi {
        fn publish(&self, files: &VirtualFileSet) -> Option<Box<dyn PublishedVirtualClipboard>> {
            let mut state = self.state.borrow_mut();
            state.publish_attempts += 1;
            state.publications.push(files.clone());
            if !state.publish_results.pop_front().unwrap_or(true) {
                return None;
            }
            state.next_id += 1;
            let id = state.next_id;
            state.current_id = Some(id);
            Some(Box::new(FakeVirtualPublication {
                id,
                state: Rc::clone(&self.state),
            }))
        }
    }

    struct FakeVirtualPublication {
        id: usize,
        state: Rc<RefCell<FakeVirtualState>>,
    }

    impl PublishedVirtualClipboard for FakeVirtualPublication {
        fn is_current(&self) -> bool {
            let mut state = self.state.borrow_mut();
            state.current_queries += 1;
            state
                .current_results
                .pop_front()
                .unwrap_or(state.current_id == Some(self.id))
        }

        fn clear(&self) -> bool {
            let mut state = self.state.borrow_mut();
            state.clear_attempts += 1;
            let cleared = state.clear_results.pop_front().unwrap_or(true);
            if cleared && state.current_id == Some(self.id) {
                state.current_id = None;
            }
            cleared
        }
    }

    impl ClipboardApi for FakeClipboardApi {
        fn register_png_format(&self) -> u32 {
            self.state.borrow().png_format
        }

        fn available(&self, format: u32) -> bool {
            let mut state = self.state.borrow_mut();
            state.availability_queries.push(format);
            if let Some(value) = state
                .available_results
                .get_mut(&format)
                .and_then(VecDeque::pop_front)
            {
                return value;
            }
            state.available.get(&format).copied().unwrap_or(false)
        }

        fn data(&self, format: u32) -> HANDLE {
            self.state
                .borrow()
                .data
                .get(&format)
                .copied()
                .unwrap_or(ptr::null_mut())
        }

        fn sequence_number(&self) -> u32 {
            self.state.borrow().sequence
        }

        fn owner(&self) -> usize {
            self.state.borrow().owner
        }

        fn open(&self, window: HWND) -> bool {
            let mut state = self.state.borrow_mut();
            let attempt = state.opens.len() + 1;
            state.opens.push((window as usize, attempt));
            state.open_results.pop_front().unwrap_or(true)
        }

        fn close(&self) {
            self.state.borrow_mut().closes += 1;
        }

        fn sleep(&self, milliseconds: u32) {
            self.state.borrow_mut().sleeps.push(milliseconds);
        }

        fn empty(&self) {
            self.state.borrow_mut().empties += 1;
        }

        fn set_data(&self, format: u32, block: HANDLE) -> bool {
            let mut state = self.state.borrow_mut();
            state.set_calls.push((format, block as usize));
            state.set_results.pop_front().unwrap_or(true)
        }

        fn drop_count(&self, _drop: HANDLE) -> u32 {
            self.state.borrow().drop_items.len() as u32
        }

        fn drop_length(&self, _drop: HANDLE, index: u32) -> usize {
            let state = self.state.borrow();
            let item = &state.drop_items[index as usize];
            item.length.unwrap_or(item.path.len())
        }

        fn drop_path(&self, _drop: HANDLE, index: u32, buffer: &mut [u16]) -> usize {
            let state = self.state.borrow();
            let item = &state.drop_items[index as usize];
            let length = item.path.len().min(buffer.len());
            buffer[..length].copy_from_slice(&item.path[..length]);
            item.written.unwrap_or(length)
        }
    }

    #[derive(Default)]
    struct FakeBitmapState {
        dimensions: (i32, i32),
        dc: usize,
        lines: i32,
        pixel: u32,
        deleted: Vec<usize>,
        width: i32,
        height: i32,
    }

    #[derive(Clone)]
    struct FakeBitmapApi {
        state: Rc<RefCell<FakeBitmapState>>,
    }

    impl BitmapApi for FakeBitmapApi {
        fn dimensions(&self, _bitmap: HBITMAP) -> (i32, i32) {
            self.state.borrow().dimensions
        }

        fn create_compatible_dc(&self) -> HDC {
            self.state.borrow().dc as HDC
        }

        fn dibits(
            &self,
            _dc: HDC,
            _bitmap: HBITMAP,
            width: i32,
            height: i32,
            pixels: &mut [u8],
            info: &mut BITMAPINFO,
        ) -> i32 {
            let mut state = self.state.borrow_mut();
            state.width = width;
            state.height = height;
            info.bmiHeader.biWidth = width;
            info.bmiHeader.biHeight = height;
            pixels
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .for_each(|pixel| pixel.copy_from_slice(&state.pixel.to_ne_bytes()));
            state.lines
        }

        fn delete_dc(&self, dc: HDC) {
            self.state.borrow_mut().deleted.push(dc as usize);
        }
    }

    struct EmptyClipboardRead;

    impl ClipboardRead for EmptyClipboardRead {
        fn read(&self, _png_format: u32, _want_files: bool) -> WinClipboardRead {
            WinClipboardRead {
                notes: Vec::new(),
                sequence: 0,
                owner: 0,
                has_text: false,
                has_image: false,
                files: Vec::new(),
                text: Vec::new(),
                image: Vec::new(),
            }
        }
    }

    struct ImmediateClipboardReadSpawner;

    impl ClipboardReadSpawner for ImmediateClipboardReadSpawner {
        fn spawn(&self, task: Box<dyn FnOnce() + Send>) -> bool {
            task();
            true
        }
    }

    struct RefusedClipboardReadSpawner;

    impl ClipboardReadSpawner for RefusedClipboardReadSpawner {
        fn spawn(&self, _task: Box<dyn FnOnce() + Send>) -> bool {
            false
        }
    }

    type DeferredClipboardReadTask = Rc<RefCell<Option<Box<dyn FnOnce() + Send>>>>;

    struct DeferredClipboardReadSpawner {
        task: DeferredClipboardReadTask,
    }

    impl ClipboardReadSpawner for DeferredClipboardReadSpawner {
        fn spawn(&self, task: Box<dyn FnOnce() + Send>) -> bool {
            *self.task.borrow_mut() = Some(task);
            true
        }
    }

    struct DroppedClipboardReadSpawner;

    impl ClipboardReadSpawner for DroppedClipboardReadSpawner {
        fn spawn(&self, _task: Box<dyn FnOnce() + Send>) -> bool {
            true
        }
    }

    #[derive(Default)]
    struct FakeMutexState {
        results: VecDeque<(usize, u32)>,
        created_names: Vec<Vec<u16>>,
        released: Vec<usize>,
        closed: Vec<usize>,
    }

    #[derive(Clone)]
    struct FakeMutexApi {
        state: Rc<RefCell<FakeMutexState>>,
    }

    impl MutexApi for FakeMutexApi {
        fn create(&self, name: &[u16]) -> (HANDLE, u32) {
            let mut state = self.state.borrow_mut();
            state.created_names.push(name.to_vec());
            let (handle, error) = state.results.pop_front().unwrap_or((0, 0));
            (handle as HANDLE, error)
        }

        fn release(&self, handle: HANDLE) {
            self.state.borrow_mut().released.push(handle as usize);
        }

        fn close(&self, handle: HANDLE) {
            self.state.borrow_mut().closed.push(handle as usize);
        }
    }

    #[derive(Default)]
    struct FakeCursorState {
        input_desktop: usize,
        closed_desktops: Vec<usize>,
        foreground: usize,
        window_pid: u32,
        process_results: VecDeque<(usize, u32)>,
        process_names: HashMap<usize, (bool, Vec<u16>)>,
        closed_handles: Vec<usize>,
        current_process: usize,
        set_cursor_results: VecDeque<(bool, u32)>,
        cursor_results: VecDeque<(bool, i32, i32)>,
        monitor_result: (bool, Vec<MonitorSnapshot>),
        primary_monitor: usize,
        token_results: VecDeque<(usize, u32)>,
        token_sizes: VecDeque<u32>,
        token_integrities: VecDeque<(bool, Vec<u8>)>,
        subauthority_counts: VecDeque<u8>,
        subauthority_rids: VecDeque<u32>,
        subauthority_count: u8,
        subauthority_rid: u32,
        null_count_pointer: bool,
        null_subauthority_pointer: bool,
        subauthority_queries: Vec<(usize, u32)>,
        cursor_set_calls: Vec<(i32, i32)>,
        cursor_position_calls: usize,
    }

    #[derive(Clone)]
    struct FakeCursorSystemApi {
        state: Rc<RefCell<FakeCursorState>>,
    }

    impl CursorSystemApi for FakeCursorSystemApi {
        fn open_input_desktop(&self) -> HANDLE {
            self.state.borrow().input_desktop as HANDLE
        }

        fn close_desktop(&self, desktop: HANDLE) {
            self.state
                .borrow_mut()
                .closed_desktops
                .push(desktop as usize);
        }

        fn foreground_window(&self) -> HWND {
            self.state.borrow().foreground as HWND
        }

        fn window_process_id(&self, _window: HWND) -> u32 {
            self.state.borrow().window_pid
        }

        fn open_process(&self, _pid: u32) -> (HANDLE, u32) {
            let result = self
                .state
                .borrow_mut()
                .process_results
                .pop_front()
                .unwrap_or((0, 0));
            (result.0 as HANDLE, result.1)
        }

        fn process_name(&self, process: HANDLE) -> (bool, Vec<u16>) {
            self.state
                .borrow()
                .process_names
                .get(&(process as usize))
                .cloned()
                .unwrap_or((false, Vec::new()))
        }

        fn close_handle(&self, handle: HANDLE) {
            self.state.borrow_mut().closed_handles.push(handle as usize);
        }

        fn current_process(&self) -> HANDLE {
            self.state.borrow().current_process as HANDLE
        }

        fn set_cursor(&self, x: i32, y: i32) -> (bool, u32) {
            let mut state = self.state.borrow_mut();
            state.cursor_set_calls.push((x, y));
            state.set_cursor_results.pop_front().unwrap_or((true, 0))
        }

        fn cursor_position(&self) -> (bool, i32, i32) {
            let mut state = self.state.borrow_mut();
            state.cursor_position_calls += 1;
            state.cursor_results.pop_front().unwrap_or((false, 0, 0))
        }

        fn monitors(&self) -> (bool, Vec<MonitorSnapshot>) {
            self.state.borrow().monitor_result.clone()
        }

        fn primary_monitor(&self) -> usize {
            self.state.borrow().primary_monitor
        }

        fn open_process_token(&self, _process: HANDLE) -> (HANDLE, u32) {
            let result = self
                .state
                .borrow_mut()
                .token_results
                .pop_front()
                .unwrap_or((0, 0));
            (result.0 as HANDLE, result.1)
        }

        fn token_buffer_size(&self, _token: HANDLE) -> u32 {
            self.state.borrow_mut().token_sizes.pop_front().unwrap_or(0)
        }

        fn token_integrity(&self, _token: HANDLE, _needed: u32) -> (bool, Vec<u8>) {
            self.state
                .borrow_mut()
                .token_integrities
                .pop_front()
                .unwrap_or((false, Vec::new()))
        }

        fn subauthority_count_pointer(&self, _sid: PSID) -> *mut u8 {
            let mut state = self.state.borrow_mut();
            if let Some(count) = state.subauthority_counts.pop_front() {
                state.subauthority_count = count;
            }
            if state.null_count_pointer {
                ptr::null_mut()
            } else {
                &mut state.subauthority_count
            }
        }

        fn subauthority_pointer(&self, sid: PSID, index: u32) -> *mut u32 {
            let mut state = self.state.borrow_mut();
            state.subauthority_queries.push((sid as usize, index));
            if let Some(rid) = state.subauthority_rids.pop_front() {
                state.subauthority_rid = rid;
            }
            if state.null_subauthority_pointer {
                ptr::null_mut()
            } else {
                &mut state.subauthority_rid
            }
        }
    }

    #[derive(Default)]
    struct FakeDpapiState {
        protect_results: VecDeque<(i32, Option<Vec<u8>>)>,
        unprotect_results: VecDeque<(i32, Option<Vec<u8>>)>,
        lengths: Vec<(bool, u32)>,
        outputs: Vec<Vec<u8>>,
        freed: Vec<usize>,
    }

    #[derive(Clone)]
    struct FakeDpapiApi {
        state: Rc<RefCell<FakeDpapiState>>,
    }

    impl FakeDpapiApi {
        fn output(&self, result: (i32, Option<Vec<u8>>)) -> (i32, CRYPT_INTEGER_BLOB) {
            let (status, bytes) = result;
            let Some(bytes) = bytes else {
                return (status, CRYPT_INTEGER_BLOB::default());
            };
            let length = bytes.len() as u32;
            let mut state = self.state.borrow_mut();
            state.outputs.push(bytes);
            let pointer = state
                .outputs
                .last_mut()
                .expect("the output was just inserted")
                .as_mut_ptr();
            (
                status,
                CRYPT_INTEGER_BLOB {
                    cbData: length,
                    pbData: pointer,
                },
            )
        }
    }

    impl DpapiApi for FakeDpapiApi {
        fn protect(&self, input: &CRYPT_INTEGER_BLOB) -> (i32, CRYPT_INTEGER_BLOB) {
            self.state.borrow_mut().lengths.push((true, input.cbData));
            let result = self
                .state
                .borrow_mut()
                .protect_results
                .pop_front()
                .unwrap_or((0, None));
            self.output(result)
        }

        fn unprotect(&self, input: &CRYPT_INTEGER_BLOB) -> (i32, CRYPT_INTEGER_BLOB) {
            self.state.borrow_mut().lengths.push((false, input.cbData));
            let result = self
                .state
                .borrow_mut()
                .unprotect_results
                .pop_front()
                .unwrap_or((0, None));
            self.output(result)
        }

        fn free(&self, pointer: *mut c_void) {
            self.state.borrow_mut().freed.push(pointer as usize);
        }
    }

    #[derive(Default)]
    struct FakeRandomState {
        results: VecDeque<bool>,
        lengths: Vec<u32>,
    }

    #[derive(Clone)]
    struct FakeRandomApi {
        state: Rc<RefCell<FakeRandomState>>,
    }

    impl BcryptRandomApi for FakeRandomApi {
        fn generate(&self, output: &mut [u8], length: u32) -> bool {
            output.fill(0x5a);
            let mut state = self.state.borrow_mut();
            state.lengths.push(length);
            state.results.pop_front().unwrap_or(true)
        }
    }

    #[derive(Default)]
    struct FakeCngState {
        opened: VecDeque<usize>,
        set_results: VecDeque<bool>,
        set_calls: Vec<usize>,
        closed: Vec<usize>,
        generated: VecDeque<usize>,
        generated_keys: Vec<[u8; 32]>,
        destroyed: Vec<usize>,
        encrypt_results: VecDeque<(bool, usize)>,
        decrypt_results: VecDeque<(bool, usize)>,
        encrypt_calls: Vec<(usize, Vec<u8>, Vec<u8>)>,
        decrypt_calls: Vec<(usize, [u8; 16], Vec<u8>)>,
    }

    #[derive(Clone)]
    struct FakeCngApi {
        state: Rc<RefCell<FakeCngState>>,
    }

    impl CngApi for FakeCngApi {
        fn open_algorithm(&self) -> usize {
            self.state.borrow_mut().opened.pop_front().unwrap_or(0)
        }

        fn set_gcm(&self, algorithm: usize) -> bool {
            let mut state = self.state.borrow_mut();
            state.set_calls.push(algorithm);
            state.set_results.pop_front().unwrap_or(true)
        }

        fn close_algorithm(&self, algorithm: usize) {
            self.state.borrow_mut().closed.push(algorithm);
        }

        fn generate_key(&self, _algorithm: usize, key: &[u8; 32]) -> usize {
            let mut state = self.state.borrow_mut();
            state.generated_keys.push(*key);
            state.generated.pop_front().unwrap_or(0)
        }

        fn destroy_key(&self, key: usize) {
            self.state.borrow_mut().destroyed.push(key);
        }

        fn encrypt(
            &self,
            key: usize,
            _nonce: &[u8; 12],
            aad: &[u8],
            plaintext: &[u8],
            ciphertext: &mut [u8],
            tag: &mut [u8; 16],
        ) -> (bool, usize) {
            ciphertext.fill(0xab);
            tag.fill(0xcd);
            let mut state = self.state.borrow_mut();
            state
                .encrypt_calls
                .push((key, aad.to_vec(), plaintext.to_vec()));
            state
                .encrypt_results
                .pop_front()
                .unwrap_or((true, plaintext.len()))
        }

        fn decrypt(
            &self,
            key: usize,
            _nonce: &[u8; 12],
            _aad: &[u8],
            ciphertext: &[u8],
            tag: &[u8; 16],
            plaintext: &mut [u8],
        ) -> (bool, usize) {
            plaintext.fill(0xee);
            let mut state = self.state.borrow_mut();
            state.decrypt_calls.push((key, *tag, ciphertext.to_vec()));
            state
                .decrypt_results
                .pop_front()
                .unwrap_or((true, ciphertext.len()))
        }
    }

    struct FakeHidRead {
        ok: bool,
        error: u32,
        bytes: Vec<u8>,
        reported: Option<u32>,
        completion: Option<(bool, u32, u32)>,
    }

    struct FakeHidWrite {
        result: (bool, u32, u32),
        completion: Option<(bool, u32, u32)>,
    }

    #[derive(Default)]
    struct FakeHidState {
        sets: VecDeque<(HDEVINFO, u32)>,
        closed_sets: Vec<HDEVINFO>,
        enumerations: VecDeque<bool>,
        detail_sizes: VecDeque<u32>,
        interface_details: VecDeque<(bool, Option<Vec<u16>>)>,
        create_files: VecDeque<(usize, u32)>,
        create_file_calls: Vec<(String, u32, u32, u32)>,
        closed_handles: Vec<usize>,
        attributes: VecDeque<(bool, u16, u16)>,
        preparsed: VecDeque<bool>,
        caps: VecDeque<(bool, HIDP_CAPS)>,
        freed_preparsed: Vec<usize>,
        serials: VecDeque<Vec<u16>>,
        input_buffers: VecDeque<(bool, u32)>,
        events: VecDeque<(usize, u32)>,
        reset_results: VecDeque<bool>,
        reads: VecDeque<FakeHidRead>,
        writes: VecDeque<FakeHidWrite>,
        completions: VecDeque<(bool, u32, u32)>,
        wait_results: VecDeque<bool>,
        reset_events: Vec<usize>,
        wait_calls: Vec<(usize, u32)>,
        canceled: Vec<(usize, usize)>,
        write_calls: Vec<(usize, Vec<u8>)>,
        close_calls_ordered: Vec<usize>,
    }

    #[derive(Clone)]
    struct FakeHidSystemApi {
        state: Rc<RefCell<FakeHidState>>,
    }

    impl HidSystemApi for FakeHidSystemApi {
        fn open_set(&self) -> (HDEVINFO, u32) {
            self.state.borrow_mut().sets.pop_front().unwrap_or((-1, 0))
        }

        fn close_set(&self, set: HDEVINFO) {
            self.state.borrow_mut().closed_sets.push(set);
        }

        fn enumerate_interface(
            &self,
            _set: HDEVINFO,
            _member: u32,
            _interface: *mut SP_DEVICE_INTERFACE_DATA,
        ) -> bool {
            self.state
                .borrow_mut()
                .enumerations
                .pop_front()
                .unwrap_or(false)
        }

        fn detail_size(&self, _set: HDEVINFO, _interface: &SP_DEVICE_INTERFACE_DATA) -> u32 {
            self.state
                .borrow_mut()
                .detail_sizes
                .pop_front()
                .unwrap_or(0)
        }

        fn interface_detail(
            &self,
            _set: HDEVINFO,
            _interface: &SP_DEVICE_INTERFACE_DATA,
            detail: *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W,
            needed: u32,
        ) -> bool {
            let (ok, words) = self
                .state
                .borrow_mut()
                .interface_details
                .pop_front()
                .unwrap_or((false, None));
            if ok && let Some(words) = words {
                let offset = std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
                let bytes = needed as usize;
                let detail = detail.cast::<u8>();
                for (index, word) in words.into_iter().enumerate() {
                    let at = offset + index * std::mem::size_of::<u16>();
                    if at + std::mem::size_of::<u16>() <= bytes {
                        unsafe {
                            ptr::write_unaligned(detail.add(at).cast::<u16>(), word);
                        }
                    }
                }
            }
            ok
        }

        fn create_file(&self, path: &str, access: u32, share: u32, flags: u32) -> (HANDLE, u32) {
            let mut state = self.state.borrow_mut();
            state
                .create_file_calls
                .push((path.to_owned(), access, share, flags));
            let (handle, error) = state
                .create_files
                .pop_front()
                .unwrap_or((INVALID_HANDLE_VALUE as usize, 0));
            (handle as HANDLE, error)
        }

        fn close_handle(&self, handle: HANDLE) {
            let mut state = self.state.borrow_mut();
            state.closed_handles.push(handle as usize);
            state.close_calls_ordered.push(handle as usize);
        }

        fn attributes(&self, _handle: HANDLE) -> (bool, u16, u16) {
            self.state
                .borrow_mut()
                .attributes
                .pop_front()
                .unwrap_or((false, 0, 0))
        }

        fn get_preparsed(&self, _handle: HANDLE, output: *mut PHIDP_PREPARSED_DATA) -> bool {
            let ok = self
                .state
                .borrow_mut()
                .preparsed
                .pop_front()
                .unwrap_or(false);
            unsafe {
                *output = if ok { 0x55 as PHIDP_PREPARSED_DATA } else { 0 };
            }
            ok
        }

        fn get_caps(&self, _preparsed: PHIDP_PREPARSED_DATA, output: *mut HIDP_CAPS) -> bool {
            let (ok, caps) = self
                .state
                .borrow_mut()
                .caps
                .pop_front()
                .unwrap_or((false, HIDP_CAPS::default()));
            unsafe {
                *output = caps;
            }
            ok
        }

        fn free_preparsed(&self, preparsed: PHIDP_PREPARSED_DATA) {
            self.state
                .borrow_mut()
                .freed_preparsed
                .push(preparsed as usize);
        }

        fn serial(&self, _handle: HANDLE) -> Vec<u16> {
            self.state
                .borrow_mut()
                .serials
                .pop_front()
                .unwrap_or_default()
        }

        fn set_input_buffers(&self, _handle: HANDLE, _count: u32) -> (bool, u32) {
            self.state
                .borrow_mut()
                .input_buffers
                .pop_front()
                .unwrap_or((true, 0))
        }

        fn create_event(&self) -> (HANDLE, u32) {
            let (event, error) = self.state.borrow_mut().events.pop_front().unwrap_or((0, 0));
            (event as HANDLE, error)
        }

        fn reset_event(&self, event: HANDLE) -> bool {
            let mut state = self.state.borrow_mut();
            state.reset_events.push(event as usize);
            state.reset_results.pop_front().unwrap_or(true)
        }

        fn read_file(
            &self,
            _handle: HANDLE,
            buffer: &mut [u8],
            _overlapped: *mut OVERLAPPED,
        ) -> (bool, u32) {
            let mut state = self.state.borrow_mut();
            let Some(read) = state.reads.pop_front() else {
                return (false, 0);
            };
            let copied = read.bytes.len().min(buffer.len());
            buffer[..copied].copy_from_slice(&read.bytes[..copied]);
            if read.ok || read.error == ERROR_IO_PENDING {
                state.completions.push_back(read.completion.unwrap_or((
                    true,
                    read.reported.unwrap_or(read.bytes.len() as u32),
                    0,
                )));
            }
            (read.ok, read.error)
        }

        fn wait_event(&self, event: HANDLE, timeout_ms: u32) -> bool {
            let mut state = self.state.borrow_mut();
            state.wait_calls.push((event as usize, timeout_ms));
            state.wait_results.pop_front().unwrap_or(false)
        }

        fn overlapped_result(
            &self,
            _handle: HANDLE,
            _overlapped: &mut OVERLAPPED,
            _wait: bool,
        ) -> (bool, u32, u32) {
            self.state
                .borrow_mut()
                .completions
                .pop_front()
                .unwrap_or((false, 0, 6))
        }

        fn cancel_io(&self, handle: HANDLE, overlapped: &OVERLAPPED) {
            self.state
                .borrow_mut()
                .canceled
                .push((handle as usize, overlapped as *const OVERLAPPED as usize));
        }

        fn write_file(
            &self,
            handle: HANDLE,
            bytes: &[u8],
            _overlapped: &mut OVERLAPPED,
        ) -> (bool, u32, u32) {
            let mut state = self.state.borrow_mut();
            state.write_calls.push((handle as usize, bytes.to_vec()));
            let Some(write) = state.writes.pop_front() else {
                return (false, 0, 0);
            };
            if !write.result.0 && write.result.1 == ERROR_IO_PENDING {
                state.completions.push_back(write.completion.unwrap_or((
                    true,
                    bytes.len() as u32,
                    0,
                )));
            }
            write.result
        }
    }

    type FakeClipboardParts = (
        WinClipboard,
        Rc<RefCell<FakeClipboardState>>,
        Rc<RefCell<FakeGlobalMemoryApi>>,
        Rc<RefCell<Vec<String>>>,
    );

    fn fake_clipboard(configure: impl FnOnce(&mut FakeClipboardState)) -> FakeClipboardParts {
        let (virtual_clipboard, _) = FakeVirtualClipboardApi::create();
        fake_clipboard_with_virtual(configure, virtual_clipboard)
    }

    fn fake_clipboard_with_virtual(
        configure: impl FnOnce(&mut FakeClipboardState),
        virtual_clipboard: Rc<dyn VirtualClipboardApi>,
    ) -> FakeClipboardParts {
        let mut state = FakeClipboardState {
            png_format: 0xC001,
            ..FakeClipboardState::default()
        };
        configure(&mut state);
        let clipboard_state = Rc::new(RefCell::new(state));
        let clipboard_api = Rc::new(FakeClipboardApi {
            state: Rc::clone(&clipboard_state),
        });
        let memory_state = Rc::new(RefCell::new(FakeGlobalMemoryApi::default()));
        let memory: Rc<RefCell<Box<dyn GlobalMemoryApi>>> = Rc::new(RefCell::new(Box::new(
            SharedGlobalMemoryApi(Rc::clone(&memory_state)),
        )));
        let messages = Rc::new(RefCell::new(Vec::new()));
        let logged = Rc::clone(&messages);
        let clipboard = WinClipboard::with_platform(
            ptr::null_mut(),
            clipboard_api,
            memory,
            Arc::new(EmptyClipboardRead),
            Rc::new(ImmediateClipboardReadSpawner),
            virtual_clipboard,
            move |message| logged.borrow_mut().push(message.to_owned()),
        );
        (clipboard, clipboard_state, memory_state, messages)
    }

    fn fake_hid_interface(path: &str) -> HidInterface {
        HidInterface {
            path: path.to_owned(),
            serial: "serial".to_owned(),
            vendor_id: 0x1209,
            product_id: 0xD35C,
            usage_page: 0xFF00,
            usage: 0x20,
            input_report_bytes: 65,
            output_report_bytes: 65,
        }
    }

    fn hid_detail_words(path: &str, nul: bool) -> Vec<u16> {
        path.encode_utf16().chain(nul.then_some(0)).collect()
    }

    fn hid_detail_size(words: usize) -> u32 {
        (std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath)
            + words * std::mem::size_of::<u16>()) as u32
    }

    fn fake_hid_caps() -> HIDP_CAPS {
        HIDP_CAPS {
            UsagePage: 0xFF00,
            Usage: 0x20,
            InputReportByteLength: 65,
            OutputReportByteLength: 65,
            ..HIDP_CAPS::default()
        }
    }

    fn open_fake_hid_channel(
        configure: impl FnOnce(&mut FakeHidState),
    ) -> (
        WinHidBackend,
        Box<dyn HidChannel>,
        Rc<RefCell<FakeHidState>>,
    ) {
        open_fake_hid_channel_with_interface(fake_hid_interface(r"\?\hid#channel"), configure)
    }

    fn open_fake_hid_channel_with_interface(
        interface: HidInterface,
        configure: impl FnOnce(&mut FakeHidState),
    ) -> (
        WinHidBackend,
        Box<dyn HidChannel>,
        Rc<RefCell<FakeHidState>>,
    ) {
        let mut state = FakeHidState {
            create_files: VecDeque::from([(100, 0)]),
            events: VecDeque::from([(10, 0)]),
            ..FakeHidState::default()
        };
        configure(&mut state);
        let state = Rc::new(RefCell::new(state));
        let mut backend = WinHidBackend::with_api(Rc::new(FakeHidSystemApi {
            state: Rc::clone(&state),
        }));
        let channel = backend.open(&interface).expect("the fake channel opens");
        (backend, channel, state)
    }

    fn tiny_dib(pixel: [u8; 4]) -> Vec<u8> {
        let mut dib = vec![0u8; 44];
        dib[0..4].copy_from_slice(&40u32.to_ne_bytes());
        dib[4..8].copy_from_slice(&1i32.to_ne_bytes());
        dib[8..12].copy_from_slice(&1i32.to_ne_bytes());
        dib[12..14].copy_from_slice(&1u16.to_ne_bytes());
        dib[14..16].copy_from_slice(&32u16.to_ne_bytes());
        dib[16..20].copy_from_slice(&BI_RGB.to_ne_bytes());
        dib[40..44].copy_from_slice(&pixel);
        dib
    }

    fn tiny_png() -> Vec<u8> {
        crate::clipboard_image::dib_to_png(&tiny_dib([0x10, 0x20, 0x30, 0xff]))
            .expect("the fixture DIB is valid")
    }

    fn temporary_path(label: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "deskhop-windows-adapters-{}-{}-{label}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn token_storage(sid: usize) -> Vec<u8> {
        let mut label: TOKEN_MANDATORY_LABEL = unsafe { std::mem::zeroed() };
        label.Label.Sid = sid as PSID;
        unsafe {
            std::slice::from_raw_parts(
                (&label as *const TOKEN_MANDATORY_LABEL).cast::<u8>(),
                std::mem::size_of::<TOKEN_MANDATORY_LABEL>(),
            )
            .to_vec()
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
        assert_eq!(path_payload_len(usize::MAX / 2), None);

        let mut api = FakeGlobalMemoryApi::default();
        free_global_with(&mut api, ptr::null_mut());
        assert!(api.freed.is_empty());

        let shared_state = Rc::new(RefCell::new(FakeGlobalMemoryApi::default()));
        let mut shared = SharedGlobalMemoryApi(Rc::clone(&shared_state));
        let block = shared.allocate(4);
        assert_eq!(shared.size(block), 4);
        shared.free(block);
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
    fn text_writes_retry_the_clipboard_and_transfer_the_owned_wide_block() {
        let (mut clipboard, clipboard_state, memory, messages) = fake_clipboard(|state| {
            state.open_results.extend([false, true]);
            state.sequence = 42;
        });

        let result = clipboard.write_text(b"hi");

        assert_eq!(result, ClipboardWriteResult::accepted(42));
        let state = clipboard_state.borrow();
        assert_eq!(state.opens.len(), 2);
        assert_eq!(state.sleeps, vec![10]);
        assert_eq!(state.empties, 1);
        assert_eq!(state.closes, 1);
        assert_eq!(state.set_calls.len(), 1);
        assert_eq!(state.set_calls[0].0, FORMAT_TEXT);
        let block = state.set_calls[0].1;
        assert_eq!(
            memory.borrow().bytes(block as HANDLE),
            Some(&[b'h', 0, b'i', 0, 0, 0][..])
        );
        assert!(memory.borrow().freed.is_empty());
        assert_eq!(
            messages.borrow().as_slice(),
            &["the clipboard took 2 attempts to open".to_owned()]
        );
    }

    #[test]
    fn failed_text_writes_release_their_block_and_report_the_failure_stage() {
        let (mut allocation_failed, _, allocation_memory, allocation_messages) =
            fake_clipboard(|_| {});
        allocation_memory.borrow_mut().fail_allocation = true;
        assert_eq!(
            allocation_failed.write_text(b"abc"),
            ClipboardWriteResult::rejected()
        );
        assert_eq!(
            allocation_failed.write_text(&[]),
            ClipboardWriteResult::rejected()
        );
        assert!(allocation_memory.borrow().freed.is_empty());
        assert_eq!(
            allocation_messages.borrow().as_slice(),
            &[
                "a payload of 3 bytes would not convert to wide text; nothing was written"
                    .to_owned()
            ]
        );

        let (mut clipboard_blocked, blocked_state, blocked_memory, blocked_messages) =
            fake_clipboard(|state| {
                state.open_results.extend([false; 5]);
            });
        assert_eq!(
            clipboard_blocked.write_text(b"abc"),
            ClipboardWriteResult::rejected()
        );
        assert_eq!(blocked_state.borrow().opens.len(), 5);
        assert_eq!(blocked_state.borrow().sleeps, vec![10, 20, 40, 80]);
        assert_eq!(blocked_memory.borrow().freed, vec![1]);
        assert_eq!(
            blocked_messages.borrow().as_slice(),
            &[
                "another program held the clipboard open through 5 attempts".to_owned(),
                "the content arrived but the clipboard would not open; it was not written"
                    .to_owned(),
            ]
        );

        let (mut clipboard_refused, refused_state, refused_memory, refused_messages) =
            fake_clipboard(|state| {
                state.set_results.push_back(false);
            });
        assert_eq!(
            clipboard_refused.write_text(b"abc"),
            ClipboardWriteResult::rejected()
        );
        assert_eq!(refused_state.borrow().empties, 1);
        assert_eq!(refused_state.borrow().closes, 1);
        assert_eq!(refused_memory.borrow().freed, vec![1]);
        assert_eq!(
            refused_messages.borrow().as_slice(),
            &["the clipboard refused an arriving payload; it is now empty".to_owned()]
        );
    }

    #[test]
    fn image_writes_publish_complete_or_partial_sets_and_release_refused_blocks() {
        let png = tiny_png();

        let (mut complete, complete_state, complete_memory, complete_messages) =
            fake_clipboard(|state| state.sequence = 77);
        assert_eq!(
            complete.write_image(&png, Some(77)),
            ClipboardWriteResult::accepted(77)
        );
        assert_eq!(
            complete_state
                .borrow()
                .set_calls
                .iter()
                .map(|call| call.0)
                .collect::<Vec<_>>(),
            vec![0xC001, FORMAT_DIBV5, FORMAT_DIB]
        );
        assert_eq!(complete_memory.borrow().allocation_sizes.len(), 3);
        assert!(complete_memory.borrow().freed.is_empty());
        assert_eq!(complete_state.borrow().closes, 1);
        assert!(
            complete_messages
                .borrow()
                .last()
                .is_some_and(|message| message.contains("CF_DIBV5=yes CF_DIB=yes"))
        );

        let (mut partial, partial_state, partial_memory, _) = fake_clipboard(|state| {
            state.sequence = 88;
            state.set_results.extend([true, false, true]);
        });
        assert_eq!(
            partial.write_image(&png, Some(88)),
            ClipboardWriteResult::partial(88)
        );
        assert_eq!(partial_memory.borrow().freed, vec![2]);
        assert_eq!(partial_state.borrow().closes, 1);

        let (mut refused, refused_state, refused_memory, refused_messages) =
            fake_clipboard(|state| state.set_results.push_back(false));
        assert_eq!(
            refused.write_image(&png, None),
            ClipboardWriteResult::rejected()
        );
        assert_eq!(refused_state.borrow().set_calls.len(), 1);
        assert_eq!(refused_memory.borrow().freed, vec![1, 2, 3]);
        assert_eq!(
            refused_messages.borrow().last().map(String::as_str),
            Some("the clipboard refused an arriving image; it is now empty")
        );

        let (mut stale, stale_state, stale_memory, stale_messages) =
            fake_clipboard(|state| state.sequence = 9);
        assert_eq!(
            stale.write_image(&png, Some(8)),
            ClipboardWriteResult::rejected()
        );
        assert_eq!(stale_state.borrow().closes, 1);
        assert!(stale_state.borrow().set_calls.is_empty());
        assert_eq!(stale_memory.borrow().freed, vec![1, 2, 3]);
        assert_eq!(
            stale_messages.borrow().last().map(String::as_str),
            Some("a prefetched image was discarded because a newer Windows copy exists")
        );

        let (mut malformed, malformed_state, malformed_memory, malformed_messages) =
            fake_clipboard(|_| {});
        assert_eq!(
            malformed.write_image(b"not a png", None),
            ClipboardWriteResult::rejected()
        );
        assert!(malformed_state.borrow().opens.is_empty());
        assert_eq!(malformed_memory.borrow().allocation_sizes, vec![9]);
        assert_eq!(malformed_memory.borrow().freed, vec![1]);
        assert_eq!(
            malformed_messages.borrow().as_slice(),
            &[
                "an arriving image could not build PNG, CF_DIBV5, and CF_DIB; nothing was written"
                    .to_owned()
            ]
        );

        let (mut no_png_format, no_png_state, no_png_memory, _) =
            fake_clipboard(|state| state.png_format = 0);
        assert_eq!(
            no_png_format.write_image(&png, None),
            ClipboardWriteResult::rejected()
        );
        assert_eq!(no_png_memory.borrow().allocation_sizes.len(), 2);
        assert_eq!(no_png_memory.borrow().freed, vec![1, 2]);
        assert!(no_png_state.borrow().opens.is_empty());

        let (mut blocked, blocked_state, blocked_memory, blocked_messages) =
            fake_clipboard(|state| state.open_results.extend([false; 5]));
        assert_eq!(
            blocked.write_image(&png, None),
            ClipboardWriteResult::rejected()
        );
        assert_eq!(blocked_state.borrow().opens.len(), 5);
        assert_eq!(blocked_memory.borrow().freed, vec![1, 2, 3]);
        assert_eq!(
            blocked_messages.borrow().last().map(String::as_str),
            Some("the image arrived but the clipboard would not open; it was not written")
        );

        let (mut dib_refused, dib_state, dib_memory, _) = fake_clipboard(|state| {
            state.sequence = 89;
            state.set_results.extend([true, true, false]);
        });
        assert_eq!(
            dib_refused.write_image(&png, Some(89)),
            ClipboardWriteResult::partial(89)
        );
        assert_eq!(dib_state.borrow().set_calls.len(), 3);
        assert_eq!(dib_memory.borrow().freed, vec![3]);
        assert_eq!(dib_state.borrow().closes, 1);
    }

    #[test]
    fn bundles_publish_available_formats_and_fall_back_to_either_usable_part() {
        let png = tiny_png();

        let (mut complete, complete_state, complete_memory, complete_messages) =
            fake_clipboard(|state| state.sequence = 61);
        assert_eq!(
            complete.write_bundle(b"hello", &png),
            ClipboardWriteResult::accepted(61)
        );
        assert_eq!(
            complete_state
                .borrow()
                .set_calls
                .iter()
                .map(|call| call.0)
                .collect::<Vec<_>>(),
            vec![FORMAT_TEXT, 0xC001, FORMAT_DIBV5, FORMAT_DIB]
        );
        assert_eq!(complete_memory.borrow().allocation_sizes.len(), 4);
        assert!(complete_memory.borrow().freed.is_empty());
        assert_eq!(
            complete_messages.borrow().last().map(String::as_str),
            Some("published arriving bundle: CF_UNICODETEXT=yes PNG=yes CF_DIBV5=yes CF_DIB=yes")
        );

        let (mut partial, partial_state, partial_memory, _) = fake_clipboard(|state| {
            state.sequence = 62;
            state.set_results.extend([false, true, false, true]);
        });
        assert_eq!(
            partial.write_bundle(b"hello", &png),
            ClipboardWriteResult::accepted(62)
        );
        assert_eq!(partial_memory.borrow().freed, vec![1, 3]);
        assert_eq!(partial_state.borrow().set_calls.len(), 4);

        let (mut nothing, nothing_state, nothing_memory, _) = fake_clipboard(|state| {
            state.sequence = 63;
            state.set_results.extend([false; 4]);
        });
        assert_eq!(
            nothing.write_bundle(b"hello", &png),
            ClipboardWriteResult::partial(63)
        );
        assert_eq!(nothing_memory.borrow().freed, vec![1, 2, 3, 4]);
        assert_eq!(nothing_state.borrow().closes, 1);

        let (mut blocked, blocked_state, blocked_memory, blocked_messages) =
            fake_clipboard(|state| state.open_results.extend([false; 5]));
        assert_eq!(
            blocked.write_bundle(b"hello", &png),
            ClipboardWriteResult::rejected()
        );
        assert_eq!(blocked_state.borrow().opens.len(), 5);
        assert_eq!(blocked_memory.borrow().freed, vec![1, 2, 3, 4]);
        assert_eq!(
            blocked_messages.borrow().last().map(String::as_str),
            Some("a bundle arrived but the clipboard would not open; it was not written")
        );

        let (mut text_only, text_state, text_memory, text_messages) =
            fake_clipboard(|state| state.sequence = 64);
        assert_eq!(
            text_only.write_bundle(b"hello", b"not a png"),
            ClipboardWriteResult::accepted(64)
        );
        assert_eq!(text_memory.borrow().freed, vec![1, 2]);
        assert_eq!(
            text_state
                .borrow()
                .set_calls
                .iter()
                .map(|call| call.0)
                .collect::<Vec<_>>(),
            vec![FORMAT_TEXT]
        );
        assert_eq!(
            text_messages.borrow().first().map(String::as_str),
            Some(
                "an arriving bundle's picture could not build PNG, CF_DIBV5, and CF_DIB; its text is written alone"
            )
        );

        let (mut image_only, image_state, image_memory, image_messages) =
            fake_clipboard(|state| state.sequence = 65);
        assert_eq!(
            image_only.write_bundle(&[], &png),
            ClipboardWriteResult::accepted(65)
        );
        assert_eq!(image_memory.borrow().freed, vec![1, 2, 3]);
        assert_eq!(image_state.borrow().set_calls.len(), 3);
        assert_eq!(
            image_messages.borrow().first().map(String::as_str),
            Some(
                "an arriving bundle's text would not convert to wide text; its picture is written alone"
            )
        );

        let (mut no_registered_png, no_png_state, no_png_memory, _) = fake_clipboard(|state| {
            state.png_format = 0;
            state.sequence = 66;
        });
        assert_eq!(
            no_registered_png.write_bundle(b"hello", &png),
            ClipboardWriteResult::accepted(66)
        );
        assert_eq!(no_png_memory.borrow().freed, vec![1, 2, 3]);
        assert_eq!(
            no_png_state
                .borrow()
                .set_calls
                .iter()
                .map(|call| call.0)
                .collect::<Vec<_>>(),
            vec![FORMAT_TEXT]
        );

        let (mut image_allocation, image_allocation_state, image_allocation_memory, _) =
            fake_clipboard(|state| state.sequence = 67);
        image_allocation_memory.borrow_mut().fail_allocation_at = Some(2);
        assert_eq!(
            image_allocation.write_bundle(b"hello", &png),
            ClipboardWriteResult::accepted(67)
        );
        assert_eq!(image_allocation_memory.borrow().freed, vec![1, 2, 3]);
        assert_eq!(
            image_allocation_state
                .borrow()
                .set_calls
                .iter()
                .map(|call| call.0)
                .collect::<Vec<_>>(),
            vec![FORMAT_TEXT]
        );

        let (mut text_allocation, text_allocation_state, text_allocation_memory, _) =
            fake_clipboard(|state| state.sequence = 68);
        text_allocation_memory.borrow_mut().fail_allocation_at = Some(1);
        assert_eq!(
            text_allocation.write_bundle(b"hello", &png),
            ClipboardWriteResult::accepted(68)
        );
        assert_eq!(text_allocation_memory.borrow().freed, vec![1, 2, 3]);
        assert_eq!(
            text_allocation_state
                .borrow()
                .set_calls
                .iter()
                .map(|call| call.0)
                .collect::<Vec<_>>(),
            vec![0xC001, FORMAT_DIBV5, FORMAT_DIB]
        );
    }

    #[test]
    fn file_writes_validate_allocation_open_and_clipboard_refusal() {
        let paths = [
            PathBuf::from(r"C:\drop\one.txt"),
            PathBuf::from(r"C:\drop\two.txt"),
        ];

        let (mut empty, empty_state, _, _) = fake_clipboard(|_| {});
        assert_eq!(empty.write_files(&[]), ClipboardWriteResult::rejected());
        assert!(empty_state.borrow().opens.is_empty());

        let (mut allocation_failed, _, allocation_memory, allocation_messages) =
            fake_clipboard(|_| {});
        allocation_memory.borrow_mut().fail_allocation = true;
        assert_eq!(
            allocation_failed.write_files(&paths),
            ClipboardWriteResult::rejected()
        );
        assert_eq!(
            allocation_messages.borrow().as_slice(),
            &["a file list could not be allocated".to_owned()]
        );

        let (mut blocked, blocked_state, blocked_memory, blocked_messages) =
            fake_clipboard(|state| state.open_results.extend([false; 5]));
        assert_eq!(
            blocked.write_files(&paths),
            ClipboardWriteResult::rejected()
        );
        assert_eq!(blocked_state.borrow().opens.len(), 5);
        assert_eq!(blocked_memory.borrow().freed, vec![1]);
        assert_eq!(
            blocked_messages.borrow().as_slice(),
            &[
                "another program held the clipboard open through 5 attempts".to_owned(),
                "the clipboard would not open for 2 arriving file(s); they are on disk but cannot be pasted"
                    .to_owned(),
            ]
        );

        let (mut refused, refused_state, refused_memory, refused_messages) =
            fake_clipboard(|state| {
                state.sequence = 73;
                state.set_results.push_back(false);
            });
        assert_eq!(
            refused.write_files(&paths),
            ClipboardWriteResult::partial(73)
        );
        assert_eq!(refused_state.borrow().set_calls[0].0, FORMAT_HDROP);
        assert_eq!(refused_memory.borrow().freed, vec![1]);
        assert_eq!(refused_state.borrow().closes, 1);
        assert_eq!(
            refused_messages.borrow().as_slice(),
            &["the clipboard refused a list of 2 arriving file(s)".to_owned()]
        );

        let (mut accepted, accepted_state, accepted_memory, accepted_messages) =
            fake_clipboard(|state| state.sequence = 74);
        assert_eq!(
            accepted.write_files(&paths),
            ClipboardWriteResult::accepted(74)
        );
        assert_eq!(accepted_state.borrow().set_calls.len(), 1);
        assert!(accepted_memory.borrow().freed.is_empty());
        assert_eq!(
            accepted_messages.borrow().as_slice(),
            &["2 file(s) written and put on the clipboard".to_owned()]
        );
    }

    fn virtual_files(contents: &[u8]) -> VirtualFileSet {
        VirtualFileSet::prepare(crate::clip::FileDelivery {
            files: vec![crate::clip::FileEntry {
                name: "report.bin".to_owned(),
                size: contents.len() as u64,
            }],
            bytes: contents.to_vec(),
        })
        .expect("the virtual file fixture is valid")
    }

    #[test]
    fn virtual_files_stay_current_until_replaced_and_active_readers_finish() {
        let (virtual_clipboard, virtual_state) = FakeVirtualClipboardApi::create();
        let (mut clipboard, clipboard_state, _, messages) =
            fake_clipboard_with_virtual(|state| state.sequence = 81, virtual_clipboard);
        let first = virtual_files(b"first");
        let second = virtual_files(b"second");
        let mut active = first.open(0).expect("an active first-paste stream");

        assert_eq!(
            clipboard.write_virtual_files(&first),
            ClipboardWriteResult::accepted(81)
        );
        assert!(first.is_available());
        assert_eq!(
            clipboard.write_virtual_files(&second),
            ClipboardWriteResult::accepted(81)
        );

        assert!(!first.is_available());
        assert!(!first.is_released(), "the active paste can still read");
        assert!(second.is_available());
        let mut contents = [0; 5];
        assert_eq!(active.read(&mut contents), 5);
        assert_eq!(&contents, b"first");
        drop(active);
        assert!(first.is_released());
        assert_eq!(clipboard_state.borrow().opens.len(), 0);
        assert_eq!(
            messages.borrow().as_slice(),
            [
                "1 virtual file(s) published; they remain available for repeated pastes until the clipboard changes",
                "1 virtual file(s) published; they remain available for repeated pastes until the clipboard changes",
            ]
        );
        assert_eq!(
            virtual_state.borrow().publications.len(),
            2,
            "each publication retained its independent generation"
        );
    }

    #[test]
    fn external_clipboard_replacement_retires_virtual_data_without_clearing_it() {
        let (virtual_clipboard, virtual_state) = FakeVirtualClipboardApi::create();
        let (mut clipboard, _, _, _) =
            fake_clipboard_with_virtual(|state| state.sequence = 82, virtual_clipboard);
        let files = virtual_files(b"owned");

        assert_eq!(
            clipboard.write_virtual_files(&files),
            ClipboardWriteResult::accepted(82)
        );
        virtual_state.borrow_mut().current_id = None;

        assert_eq!(NativeClipboard::sequence_number(&mut clipboard), 82);
        assert!(files.is_released());
        assert_eq!(virtual_state.borrow().clear_attempts, 0);
        assert!(clipboard.published_virtual.is_none());
    }

    #[test]
    fn every_native_entry_point_detects_a_replaced_virtual_clipboard() {
        type ClipboardOperation = fn(&mut WinClipboard);
        let operations: [(&str, ClipboardOperation); 3] = [
            ("owner", |clipboard| {
                assert_eq!(NativeClipboard::owner_token(clipboard), 0);
            }),
            ("snapshot", |clipboard| {
                let _ = NativeClipboard::read_snapshot(clipboard, true);
            }),
            ("begin", |clipboard| {
                let _ = NativeClipboard::begin_read(clipboard, true);
                clipboard.pending_read = None;
            }),
        ];
        for (operation, run) in operations {
            let (virtual_clipboard, virtual_state) = FakeVirtualClipboardApi::create();
            let (mut clipboard, _, _, _) =
                fake_clipboard_with_virtual(|state| state.sequence = 83, virtual_clipboard);
            let files = virtual_files(b"owned");
            assert_eq!(
                clipboard.write_virtual_files(&files),
                ClipboardWriteResult::accepted(83)
            );
            virtual_state.borrow_mut().current_id = None;

            run(&mut clipboard);

            assert!(files.is_released(), "{operation} must retire replaced data");
            assert_eq!(virtual_state.borrow().clear_attempts, 0);
        }
    }

    #[test]
    fn a_native_text_write_retires_the_virtual_file_generation() {
        let (virtual_clipboard, virtual_state) = FakeVirtualClipboardApi::create();
        let (mut clipboard, clipboard_state, _, _) =
            fake_clipboard_with_virtual(|state| state.sequence = 84, virtual_clipboard);
        let files = virtual_files(b"owned");
        clipboard.write_virtual_files(&files);

        assert_eq!(
            clipboard.write_text(b"replacement"),
            ClipboardWriteResult::accepted(84)
        );

        assert!(files.is_released());
        assert_eq!(clipboard_state.borrow().empties, 1);
        assert_eq!(virtual_state.borrow().clear_attempts, 0);
    }

    #[test]
    fn failed_ole_publication_requests_cf_hdrop_fallback_without_retiring_the_current_set() {
        let (virtual_clipboard, virtual_state) = FakeVirtualClipboardApi::create();
        virtual_state
            .borrow_mut()
            .publish_results
            .extend([true, false]);
        let (mut clipboard, _, _, messages) =
            fake_clipboard_with_virtual(|state| state.sequence = 85, virtual_clipboard);
        let current = virtual_files(b"current");
        let fallback = virtual_files(b"fallback");
        clipboard.write_virtual_files(&current);

        assert_eq!(
            clipboard.write_virtual_files(&fallback),
            ClipboardWriteResult::fallback_required()
        );

        assert!(current.is_available());
        assert!(fallback.is_available());
        assert_eq!(
            messages.borrow().last().map(String::as_str),
            Some("the virtual file clipboard could not be published through OLE")
        );
    }

    #[test]
    fn dropping_the_clipboard_clears_only_its_current_ole_generation() {
        let (virtual_clipboard, virtual_state) = FakeVirtualClipboardApi::create();
        let (mut clipboard, _, _, _) =
            fake_clipboard_with_virtual(|state| state.sequence = 86, virtual_clipboard);
        let files = virtual_files(b"owned");
        clipboard.write_virtual_files(&files);

        NativeClipboard::shutdown(&mut clipboard);

        assert!(files.is_released());
        assert_eq!(virtual_state.borrow().clear_attempts, 1);
        assert!(virtual_state.borrow().current_id.is_none());
        drop(clipboard);
        assert_eq!(virtual_state.borrow().clear_attempts, 1);

        let (virtual_clipboard, virtual_state) = FakeVirtualClipboardApi::create();
        let (mut clipboard, _, _, _) =
            fake_clipboard_with_virtual(|state| state.sequence = 87, virtual_clipboard);
        let external = virtual_files(b"external");
        clipboard.write_virtual_files(&external);
        virtual_state.borrow_mut().current_id = None;

        NativeClipboard::shutdown(&mut clipboard);

        assert!(external.is_released());
        assert_eq!(virtual_state.borrow().clear_attempts, 0);
        drop(clipboard);
    }

    #[test]
    fn shutdown_retries_ole_clear_and_reports_persistent_withdrawal_failure() {
        let (virtual_clipboard, virtual_state) = FakeVirtualClipboardApi::create();
        virtual_state.borrow_mut().clear_results.extend([false; 5]);
        let (mut clipboard, clipboard_state, _, messages) =
            fake_clipboard_with_virtual(|state| state.sequence = 88, virtual_clipboard);
        let files = virtual_files(b"stuck");
        clipboard.write_virtual_files(&files);

        drop(clipboard);

        assert!(files.is_released());
        assert_eq!(virtual_state.borrow().clear_attempts, 5);
        assert_eq!(clipboard_state.borrow().sleeps, [10, 20, 40, 80]);
        assert_eq!(
            messages.borrow().last().map(String::as_str),
            Some("the clipboard still owned retired virtual files after 5 clear attempts")
        );
    }

    #[test]
    fn shutdown_does_not_clear_a_virtual_clipboard_replaced_during_retirement() {
        let (virtual_clipboard, virtual_state) = FakeVirtualClipboardApi::create();
        virtual_state
            .borrow_mut()
            .current_results
            .extend([true, false]);
        let (mut clipboard, _, _, _) =
            fake_clipboard_with_virtual(|state| state.sequence = 89, virtual_clipboard);
        let files = virtual_files(b"replaced concurrently");
        clipboard.write_virtual_files(&files);

        NativeClipboard::shutdown(&mut clipboard);

        assert!(files.is_released());
        assert_eq!(virtual_state.borrow().current_queries, 2);
        assert_eq!(virtual_state.borrow().clear_attempts, 0);
    }

    #[test]
    fn shutdown_does_not_clear_a_clipboard_replaced_during_a_retry_delay() {
        let (virtual_clipboard, virtual_state) = FakeVirtualClipboardApi::create();
        virtual_state.borrow_mut().clear_results.push_back(false);
        virtual_state
            .borrow_mut()
            .current_results
            .extend([true, true, false]);
        let (mut clipboard, clipboard_state, _, _) =
            fake_clipboard_with_virtual(|state| state.sequence = 90, virtual_clipboard);
        let files = virtual_files(b"owned");
        clipboard.write_virtual_files(&files);

        drop(clipboard);

        assert!(files.is_released());
        assert_eq!(virtual_state.borrow().clear_attempts, 1);
        assert_eq!(clipboard_state.borrow().sleeps, [10]);
    }

    #[test]
    fn lazy_file_providers_report_growth_shrink_and_errors_without_partial_payloads() {
        let (clipboard, _, _, messages) = fake_clipboard(|_| {});
        let file = |name: &str, size: u64| WinClipboardFile {
            path: PathBuf::from(name),
            entry: crate::clip::FileEntry {
                name: name.to_owned(),
                size,
            },
        };
        let read = |file: WinClipboardFile| WinClipboardRead {
            notes: Vec::new(),
            sequence: 1,
            owner: 2,
            has_text: false,
            has_image: false,
            files: vec![file],
            text: Vec::new(),
            image: Vec::new(),
        };

        let mut grew = clipboard.finish_read_with(read(file("grew.bin", 3)), |_, _, output| {
            output.extend_from_slice(b"abc");
            FileReadResult {
                outcome: FileReadOutcome::Read,
                size_now: 4,
                error: None,
            }
        });
        let mut payload = b"stale".to_vec();
        assert!(grew.read_files.as_mut().expect("files are lazy")(
            &mut payload
        ));
        assert_eq!(payload, b"abc");

        let mut unchanged =
            clipboard.finish_read_with(read(file("same.bin", 3)), |_, _, output| {
                output.extend_from_slice(b"xyz");
                FileReadResult {
                    outcome: FileReadOutcome::Read,
                    size_now: 3,
                    error: None,
                }
            });
        payload.clear();
        assert!(unchanged.read_files.as_mut().expect("files are lazy")(
            &mut payload
        ));
        assert_eq!(payload, b"xyz");

        for (name, outcome, error, expected) in [
            (
                "shrank.bin",
                FileReadOutcome::Shrank,
                None,
                "shrank.bin is 2 bytes now and 9 were offered; it shrank since the copy, so the transfer was abandoned",
            ),
            (
                "open.bin",
                FileReadOutcome::OpenFailed,
                Some(5),
                "open.bin: open failed, error 5",
            ),
            (
                "read.bin",
                FileReadOutcome::ReadFailed,
                Some(6),
                "read.bin: read failed, error 6",
            ),
        ] {
            let mut copy =
                clipboard.finish_read_with(read(file(name, 9)), move |_, _, _| FileReadResult {
                    outcome,
                    size_now: 2,
                    error,
                });
            payload.clear();
            assert!(!copy.read_files.as_mut().expect("files are lazy")(
                &mut payload
            ));
            assert!(payload.is_empty());
            assert_eq!(messages.borrow().last().map(String::as_str), Some(expected));
        }

        assert_eq!(
            messages.borrow().first().map(String::as_str),
            Some("grew.bin grew by 1 bytes since the copy; the offered length was sent")
        );
    }

    #[test]
    fn snapshots_keep_generation_notes_and_text_consistent_with_the_locked_formats() {
        let bitmap_state = Rc::new(RefCell::new(FakeBitmapState::default()));
        let bitmap = FakeBitmapApi {
            state: bitmap_state,
        };

        let (_, empty_state, empty_memory, _) = fake_clipboard(|_| {});
        let empty_api = FakeClipboardApi {
            state: Rc::clone(&empty_state),
        };
        let empty = read_clipboard_snapshot_with(
            &empty_api,
            &mut *empty_memory.borrow_mut(),
            &bitmap,
            0xC001,
            true,
        );
        assert!(empty_state.borrow().opens.is_empty());
        assert!(!empty.has_text && !empty.has_image && empty.files.is_empty());

        let (_, blocked_state, blocked_memory, _) = fake_clipboard(|state| {
            state.available.insert(FORMAT_TEXT, true);
            state.open_results.extend([false; 5]);
        });
        let blocked_api = FakeClipboardApi {
            state: Rc::clone(&blocked_state),
        };
        let blocked = read_clipboard_snapshot_with(
            &blocked_api,
            &mut *blocked_memory.borrow_mut(),
            &bitmap,
            0xC001,
            true,
        );
        assert_eq!(
            blocked.notes,
            vec!["another program held the clipboard open through 5 attempts".to_owned()]
        );
        assert!(!blocked.has_text);
        assert_eq!(blocked_state.borrow().closes, 0);

        let (_, vanished_state, vanished_memory, _) = fake_clipboard(|state| {
            state
                .available_results
                .entry(FORMAT_TEXT)
                .or_default()
                .extend([true, false]);
            state.sequence = 11;
            state.owner = 12;
        });
        let vanished_api = FakeClipboardApi {
            state: Rc::clone(&vanished_state),
        };
        let vanished = read_clipboard_snapshot_with(
            &vanished_api,
            &mut *vanished_memory.borrow_mut(),
            &bitmap,
            0xC001,
            true,
        );
        assert_eq!((vanished.sequence, vanished.owner), (11, 12));
        assert!(!vanished.has_text && !vanished.has_image && vanished.files.is_empty());
        assert_eq!(vanished_state.borrow().closes, 1);

        let (_, text_state, text_memory, _) = fake_clipboard(|state| {
            state.available.insert(FORMAT_TEXT, true);
            state.open_results.extend([false, true]);
            state.sequence = 21;
            state.owner = 22;
        });
        let text_handle = text_memory.borrow_mut().insert(&[b'h', 0, b'i', 0, 0, 0]);
        text_state
            .borrow_mut()
            .data
            .insert(FORMAT_TEXT, text_handle);
        let text_api = FakeClipboardApi {
            state: Rc::clone(&text_state),
        };
        let text = read_clipboard_snapshot_with(
            &text_api,
            &mut *text_memory.borrow_mut(),
            &bitmap,
            0xC001,
            true,
        );
        assert_eq!(text.text, b"hi");
        assert!(text.has_text);
        assert!(!text.has_image);
        assert_eq!(
            text.notes,
            vec!["the clipboard took 2 attempts to open".to_owned()]
        );
        assert_eq!(text_state.borrow().opens.len(), 2);
        assert_eq!(text_state.borrow().sleeps, vec![10]);
        assert_eq!(text_state.borrow().closes, 1);
    }

    #[test]
    fn snapshots_read_registered_png_exactly_and_record_its_source() {
        let png = tiny_png();
        let (_, state, memory, _) = fake_clipboard(|state| {
            state.available.insert(0xC001, true);
            state.sequence = 31;
            state.owner = 32;
        });
        let handle = memory.borrow_mut().insert(&png);
        state.borrow_mut().data.insert(0xC001, handle);
        let api = FakeClipboardApi {
            state: Rc::clone(&state),
        };
        let bitmap_state = Rc::new(RefCell::new(FakeBitmapState::default()));
        let bitmap = FakeBitmapApi {
            state: bitmap_state,
        };

        let read =
            read_clipboard_snapshot_with(&api, &mut *memory.borrow_mut(), &bitmap, 0xC001, false);

        assert_eq!(read.image, png);
        assert!(read.has_image);
        assert!(!read.has_text);
        assert_eq!(
            read.notes,
            vec!["captured image from registered PNG".to_owned()]
        );
        assert_eq!((read.sequence, read.owner), (31, 32));
        assert_eq!(state.borrow().closes, 1);
    }

    #[test]
    fn snapshots_filter_non_files_and_keep_lazy_provider_boundaries() {
        let root = temporary_path("snapshot-files");
        std::fs::create_dir_all(&root).expect("the temporary directory is created");
        let kept = root.join("kept.txt");
        let missing = root.join("missing.txt");
        std::fs::write(&kept, b"abc").expect("the temporary file is written");

        let mut drop_items = vec![
            FakeDropItem {
                path: Vec::new(),
                length: Some(0),
                written: None,
            },
            FakeDropItem {
                path: "unreadable".encode_utf16().collect(),
                length: None,
                written: Some(0),
            },
            FakeDropItem::path(&missing.to_string_lossy()),
            FakeDropItem::path(&root.to_string_lossy()),
            FakeDropItem::path(&kept.to_string_lossy()),
        ];
        assert!(drop_items[0].path.is_empty());
        let mut state = FakeClipboardState {
            png_format: 0xC001,
            ..FakeClipboardState::default()
        };
        state.available.insert(FORMAT_HDROP, true);
        state.data.insert(FORMAT_HDROP, 1 as HANDLE);
        state.drop_items = std::mem::take(&mut drop_items);
        let state = Rc::new(RefCell::new(state));
        let api = FakeClipboardApi {
            state: Rc::clone(&state),
        };
        let memory = Rc::new(RefCell::new(FakeGlobalMemoryApi::default()));
        let bitmap_state = Rc::new(RefCell::new(FakeBitmapState::default()));
        let bitmap = FakeBitmapApi {
            state: bitmap_state,
        };
        let (clipboard, _, _, messages) = fake_clipboard(|_| {});

        let read =
            read_clipboard_snapshot_with(&api, &mut *memory.borrow_mut(), &bitmap, 0xC001, true);

        assert_eq!(read.files.len(), 1);
        assert_eq!(read.files[0].entry.name, "kept.txt");
        assert_eq!(read.files[0].entry.size, 3);
        assert!(read.text.is_empty() && read.image.is_empty());
        assert_eq!(clipboard_file_name(Path::new("..")), "..");
        assert!(
            read.notes
                .iter()
                .any(|note| note.starts_with("4 copied item(s) were not ordinary files"))
        );

        let mut copy = clipboard.finish_read(read);
        std::fs::write(&kept, b"abcdef").expect("the file grows before lazy read");
        let mut payload = b"stale".to_vec();
        assert!(copy.read_files.as_mut().expect("the provider is lazy")(
            &mut payload
        ));
        assert_eq!(payload, b"abc");
        assert_eq!(
            messages.borrow().last().map(String::as_str),
            Some("kept.txt grew by 3 bytes since the copy; the offered length was sent")
        );

        std::fs::remove_dir_all(&root).expect("the temporary directory is removed");

        let empty_files = Rc::new(RefCell::new(FakeClipboardState::default()));
        let empty_api = FakeClipboardApi {
            state: Rc::clone(&empty_files),
        };
        let mut notes = Vec::new();
        assert!(read_clipboard_files_with(&empty_api, &mut notes).is_empty());
        assert!(notes.is_empty());
    }

    #[test]
    fn an_image_file_list_prefers_the_native_image_when_every_file_is_an_image() {
        let root = temporary_path("snapshot-image-file");
        std::fs::create_dir_all(&root).expect("the temporary directory is created");
        let image_path = root.join("picture.png");
        let png = tiny_png();
        std::fs::write(&image_path, &png).expect("the temporary image is written");

        let (_, state, memory, _) = fake_clipboard(|state| {
            state.available.insert(FORMAT_HDROP, true);
            state.available.insert(0xC001, true);
            state.data.insert(FORMAT_HDROP, 1 as HANDLE);
            state
                .drop_items
                .push(FakeDropItem::path(&image_path.to_string_lossy()));
        });
        let png_handle = memory.borrow_mut().insert(&png);
        state.borrow_mut().data.insert(0xC001, png_handle);
        let api = FakeClipboardApi {
            state: Rc::clone(&state),
        };
        let bitmap_state = Rc::new(RefCell::new(FakeBitmapState::default()));
        let bitmap = FakeBitmapApi {
            state: bitmap_state,
        };

        let read =
            read_clipboard_snapshot_with(&api, &mut *memory.borrow_mut(), &bitmap, 0xC001, true);

        assert_eq!(read.files.len(), 1);
        assert_eq!(read.image, png);
        assert_eq!(
            read.notes,
            vec!["captured image from registered PNG".to_owned()]
        );

        std::fs::remove_dir_all(&root).expect("the temporary directory is removed");
    }

    #[test]
    fn native_image_formats_convert_png_dib_and_bitmap_and_reject_unusable_gdi_results() {
        let png = tiny_png();
        let dib = tiny_dib([0x10, 0x20, 0x30, 0xff]);
        let (_, state, memory, _) = fake_clipboard(|_| {});
        let png_handle = memory.borrow_mut().insert(&png);
        let dib_handle = memory.borrow_mut().insert(&dib);
        {
            let mut state = state.borrow_mut();
            state.data.insert(0xC001, png_handle);
            state.data.insert(FORMAT_DIBV5, dib_handle);
            state.data.insert(FORMAT_DIB, dib_handle);
            state.data.insert(FORMAT_BITMAP, 9 as HANDLE);
        }
        let api = FakeClipboardApi {
            state: Rc::clone(&state),
        };
        let bitmap_state = Rc::new(RefCell::new(FakeBitmapState {
            dimensions: (1, 1),
            dc: 7,
            lines: 1,
            pixel: 0xff30_2010,
            ..FakeBitmapState::default()
        }));
        let bitmap = FakeBitmapApi {
            state: Rc::clone(&bitmap_state),
        };

        assert_eq!(
            read_clipboard_image_with(
                &api,
                &mut *memory.borrow_mut(),
                &bitmap,
                0xC001,
                ImageFormat::Png
            ),
            Some((png.clone(), "registered PNG"))
        );
        let registered = read_clipboard_image_with(
            &api,
            &mut *memory.borrow_mut(),
            &bitmap,
            0xC001,
            ImageFormat::DibV5,
        )
        .expect("CF_DIBV5 converts");
        assert_eq!(registered.1, "CF_DIBV5");
        assert!(!registered.0.is_empty());
        let dib_png = read_clipboard_image_with(
            &api,
            &mut *memory.borrow_mut(),
            &bitmap,
            0xC001,
            ImageFormat::Dib,
        )
        .expect("CF_DIB converts");
        assert_eq!(dib_png.1, "CF_DIB");
        let bitmap_png = read_clipboard_image_with(
            &api,
            &mut *memory.borrow_mut(),
            &bitmap,
            0xC001,
            ImageFormat::Bitmap,
        )
        .expect("CF_BITMAP converts");
        assert_eq!(bitmap_png.1, "CF_BITMAP");
        assert!(!bitmap_png.0.is_empty());
        assert_eq!(bitmap_state.borrow().deleted, vec![7]);
        assert_eq!(bitmap_state.borrow().width, 1);
        assert_eq!(bitmap_state.borrow().height, 1);
        assert_eq!(
            read_clipboard_image_with(
                &api,
                &mut *memory.borrow_mut(),
                &bitmap,
                0xC001,
                ImageFormat::None
            ),
            None
        );

        let missing = FakeBitmapApi {
            state: Rc::new(RefCell::new(FakeBitmapState::default())),
        };
        assert!(bitmap_to_png_with(ptr::null_mut(), &missing).is_none());
        assert!(bitmap_to_png_with(9 as HBITMAP, &missing).is_none());
        missing.state.borrow_mut().dimensions = (1, 1);
        assert!(bitmap_to_png_with(9 as HBITMAP, &missing).is_none());
        missing.state.borrow_mut().dc = 7;
        assert!(bitmap_to_png_with(9 as HBITMAP, &missing).is_none());
        missing.state.borrow_mut().lines = 1;
        missing.state.borrow_mut().pixel = 0;
        missing.state.borrow_mut().dimensions = (i32::MAX, i32::MAX);
        assert!(bitmap_to_png_with(9 as HBITMAP, &missing).is_none());
    }

    #[test]
    fn asynchronous_reads_cover_pending_completion_disconnect_and_spawn_fallback() {
        let (mut immediate, _, _, _) = fake_clipboard(|_| {});
        assert!(immediate.begin_read(false).is_none());
        assert!(immediate.take_read().is_some());

        let (mut clipboard, _, _, messages) = fake_clipboard(|_| {});
        let task = Rc::new(RefCell::new(None));
        clipboard.spawner = Rc::new(DeferredClipboardReadSpawner {
            task: Rc::clone(&task),
        });

        assert!(clipboard.begin_read(true).is_none());
        assert!(clipboard.take_read().is_none());
        task.borrow_mut().take().expect("the task was deferred")();
        let completed = clipboard.take_read().expect("the deferred read completed");
        assert_eq!(completed.sequence, 0);
        assert!(clipboard.take_read().is_none());

        let (mut disconnected, _, _, disconnected_messages) = fake_clipboard(|_| {});
        disconnected.spawner = Rc::new(DroppedClipboardReadSpawner);
        assert!(disconnected.begin_read(false).is_none());
        assert!(disconnected.take_read().is_some());
        assert_eq!(
            disconnected_messages.borrow().as_slice(),
            &["a clipboard read thread ended without returning a snapshot".to_owned()]
        );

        let (mut refused, _, _, refused_messages) = fake_clipboard(|_| {});
        refused.spawner = Rc::new(RefusedClipboardReadSpawner);
        let inline = refused
            .begin_read(false)
            .expect("the read falls back inline");
        assert_eq!(inline.sequence, 0);
        assert_eq!(
            refused_messages.borrow().as_slice(),
            &["a clipboard read thread could not start; reading inline".to_owned()]
        );
        assert!(messages.borrow().is_empty());

        let (mut abandoned, _, _, abandoned_messages) = fake_clipboard(|_| {});
        let task = Rc::new(RefCell::new(None));
        abandoned.spawner = Rc::new(DeferredClipboardReadSpawner {
            task: Rc::clone(&task),
        });
        assert!(abandoned.begin_read(false).is_none());
        drop(abandoned);
        task.borrow_mut().take().expect("the task was deferred")();
        assert!(abandoned_messages.borrow().is_empty());

        let (sender, receiver) = mpsc::channel();
        assert!(ThreadClipboardReadSpawner.spawn(Box::new(move || {
            sender.send(7).expect("the receiver is waiting");
        })));
        assert_eq!(
            receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("the spawned thread ran"),
            7
        );
    }

    #[test]
    fn system_clipboard_bitmap_and_snapshot_adapters_use_the_inbox_libraries() {
        use windows_sys::Win32::Graphics::Gdi::{CreateCompatibleBitmap, DeleteObject};

        let clipboard = SystemClipboardApi;
        assert_ne!(clipboard.register_png_format(), 0);
        let _ = clipboard.available(FORMAT_TEXT);
        let _ = clipboard.data(FORMAT_TEXT);
        let _ = clipboard.sequence_number();
        let _ = clipboard.owner();
        let _ = clipboard.open(ptr::null_mut());
        clipboard.empty();
        let _ = clipboard.set_data(FORMAT_TEXT, ptr::null_mut());
        clipboard.close();
        clipboard.sleep(0);
        let _ = clipboard.set_data(FORMAT_TEXT, ptr::null_mut());
        clipboard.close();
        let mut memory = SystemGlobalMemoryApi;
        let drop_path = r"C:\deskhopplus-drop-test.txt";
        let drop = global_from_paths_with(&mut memory, &[PathBuf::from(drop_path)])
            .expect("HDROP allocates");
        assert_eq!(clipboard.drop_count(drop), 1);
        assert_eq!(clipboard.drop_length(drop, 0), drop_path.len());
        let mut path = vec![0u16; drop_path.len() + 1];
        assert_eq!(clipboard.drop_path(drop, 0, &mut path), drop_path.len());
        memory.free(drop);

        let bitmap_api = SystemBitmapApi;
        assert_eq!(bitmap_api.dimensions(ptr::null_mut()), (0, 0));
        let dc = bitmap_api.create_compatible_dc();
        assert!(!dc.is_null());
        let bitmap = unsafe { CreateCompatibleBitmap(dc, 1, 1) };
        assert!(!bitmap.is_null());
        assert_eq!(bitmap_api.dimensions(bitmap), (1, 1));
        let mut pixels = [0u8; 4];
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..BITMAPINFOHEADER::default()
            },
            ..BITMAPINFO::default()
        };
        assert_eq!(
            bitmap_api.dibits(dc, bitmap, 1, 1, &mut pixels, &mut info),
            1
        );
        unsafe {
            DeleteObject(bitmap.cast());
        }
        bitmap_api.delete_dc(dc);

        let read = SystemClipboardRead.read(0, false);
        assert_eq!(read.files.len(), 0);
    }

    #[test]
    fn named_mutex_handles_failure_existing_ownership_and_idempotent_release() {
        let state = Rc::new(RefCell::new(FakeMutexState {
            results: VecDeque::from([(0, 5), (11, ERROR_ALREADY_EXISTS), (12, 0)]),
            ..FakeMutexState::default()
        }));
        let api = Rc::new(FakeMutexApi {
            state: Rc::clone(&state),
        });
        let mut lock = NamedMutexLock::with_api(api);

        assert_eq!(
            lock.try_acquire("failed"),
            Err("CreateMutexW failed with Win32 error 5".to_owned())
        );
        assert_eq!(lock.try_acquire("existing"), Ok(false));
        assert_eq!(state.borrow().closed, vec![11]);
        assert_eq!(lock.try_acquire("owned"), Ok(true));
        assert_eq!(lock.try_acquire("ignored"), Ok(false));
        assert_eq!(state.borrow().created_names.len(), 3);
        assert_eq!(state.borrow().created_names[2], wide_with_nul("owned"));

        lock.release();
        lock.release();
        assert_eq!(state.borrow().released, vec![12]);
        assert_eq!(state.borrow().closed, vec![11, 12]);

        lock.handle = 13 as HANDLE;
        lock.release();
        assert_eq!(state.borrow().released, vec![12]);
        assert_eq!(state.borrow().closed, vec![11, 12, 13]);
    }

    #[test]
    fn system_mutex_adapter_clears_stale_errors_and_reports_a_real_duplicate() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "Local\\deskhop-rust-adapter-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let name = wide_with_nul(&name);
        let api = SystemMutexApi;

        unsafe {
            SetLastError(ERROR_ALREADY_EXISTS);
        }
        let (first, first_error) = api.create(&name);
        assert!(!first.is_null());
        assert_ne!(first_error, ERROR_ALREADY_EXISTS);
        let (duplicate, duplicate_error) = api.create(&name);
        assert!(!duplicate.is_null());
        assert_eq!(duplicate_error, ERROR_ALREADY_EXISTS);

        api.close(duplicate);
        api.release(first);
        api.close(first);

        let default = NamedMutexLock::default();
        assert!(default.handle.is_null());
        assert!(!default.owned);
    }

    #[test]
    fn cursor_platform_covers_secure_desktops_clamping_and_monitor_fallbacks() {
        let state = Rc::new(RefCell::new(FakeCursorState {
            cursor_results: VecDeque::from([
                (false, 0, 0),
                (true, 10, 20),
                (true, 1, 1),
                (false, 0, 0),
                (true, 3, 4),
            ]),
            set_cursor_results: VecDeque::from([(false, 5), (true, 0), (true, 0), (true, 0)]),
            ..FakeCursorState::default()
        }));
        let mut platform = WindowsCursorPlatform::with_api(Rc::new(FakeCursorSystemApi {
            state: Rc::clone(&state),
        }));

        assert!(platform.secure_desktop_active());
        state.borrow_mut().input_desktop = 7;
        assert!(!platform.secure_desktop_active());
        assert_eq!(state.borrow().closed_desktops, vec![7]);
        assert_eq!(platform.cursor_position(), None);
        assert_eq!(platform.cursor_position(), Some((10, 20)));

        let mut detail = String::new();
        assert!(!platform.set_cursor_and_verify(2, 2, &mut detail));
        assert_eq!(detail, "was refused (error 5)");
        assert!(!platform.set_cursor_and_verify(2, 2, &mut detail));
        assert_eq!(
            detail,
            "was clamped or did not reach the requested position"
        );
        assert!(!platform.set_cursor_and_verify(3, 4, &mut detail));
        assert_eq!(
            detail,
            "was clamped or did not reach the requested position"
        );
        assert!(platform.set_cursor_and_verify(3, 4, &mut detail));
        assert_eq!(
            state.borrow().cursor_set_calls,
            vec![(2, 2), (2, 2), (3, 4), (3, 4)]
        );

        let mut rects = vec![DhDisplayRect {
            x: 9,
            y: 9,
            width: 9,
            height: 9,
        }];
        let mut primary = 9usize;
        state.borrow_mut().monitor_result = (false, Vec::new());
        assert!(!platform.display_snapshot(&mut rects, &mut primary));
        state.borrow_mut().monitor_result = (true, Vec::new());
        assert!(!platform.display_snapshot(&mut rects, &mut primary));

        let first = DhDisplayRect {
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let second = DhDisplayRect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        state.borrow_mut().monitor_result = (
            true,
            vec![
                MonitorSnapshot {
                    handle: 11,
                    rect: first,
                },
                MonitorSnapshot {
                    handle: 22,
                    rect: second,
                },
            ],
        );
        state.borrow_mut().primary_monitor = 22;
        assert!(platform.display_snapshot(&mut rects, &mut primary));
        assert_eq!(primary, 1);
        assert_eq!(rects, vec![first, second]);

        state.borrow_mut().primary_monitor = 99;
        assert!(platform.display_snapshot(&mut rects, &mut primary));
        assert_eq!(primary, 0);
    }

    #[test]
    fn foreground_integrity_reports_unreadable_zero_and_ordered_integrity_results() {
        let state = Rc::new(RefCell::new(FakeCursorState::default()));
        let mut platform = WindowsCursorPlatform::with_api(Rc::new(FakeCursorSystemApi {
            state: Rc::clone(&state),
        }));
        let mut detail = "unchanged".to_owned();
        assert!(!platform.foreground_is_higher_integrity(&mut detail));
        assert_eq!(detail, "unchanged");

        state.borrow_mut().foreground = 1;
        state.borrow_mut().window_pid = 22;
        state.borrow_mut().process_results.push_back((0, 5));
        assert!(platform.foreground_is_higher_integrity(&mut detail));
        assert_eq!(detail, "pid=22 not readable (error 5)");

        let higher_state = Rc::new(RefCell::new(FakeCursorState {
            foreground: 1,
            window_pid: 22,
            process_results: VecDeque::from([(10, 0)]),
            current_process: 20,
            token_results: VecDeque::from([(100, 0), (200, 0)]),
            token_sizes: VecDeque::from([1, 1]),
            token_integrities: VecDeque::from([
                (true, token_storage(31)),
                (true, token_storage(32)),
            ]),
            subauthority_counts: VecDeque::from([2, 2]),
            subauthority_rids: VecDeque::from([0x3000, 0x2000]),
            ..FakeCursorState::default()
        }));
        higher_state.borrow_mut().process_names.insert(
            10,
            (true, r"C:\Windows\higher.exe".encode_utf16().collect()),
        );
        let mut higher = WindowsCursorPlatform::with_api(Rc::new(FakeCursorSystemApi {
            state: Rc::clone(&higher_state),
        }));
        assert!(higher.foreground_is_higher_integrity(&mut detail));
        assert_eq!(detail, "pid=22 higher.exe integrity=0x3000 own=0x2000");
        assert_eq!(higher_state.borrow().closed_handles, vec![100, 10, 200]);
        assert_eq!(
            higher_state.borrow().subauthority_queries,
            vec![(31, 1), (32, 1)]
        );

        let lower_state = Rc::new(RefCell::new(FakeCursorState {
            foreground: 1,
            window_pid: 23,
            process_results: VecDeque::from([(11, 0)]),
            current_process: 21,
            token_results: VecDeque::from([(101, 0), (201, 0)]),
            token_sizes: VecDeque::from([1, 1]),
            token_integrities: VecDeque::from([
                (true, token_storage(33)),
                (true, token_storage(34)),
            ]),
            subauthority_counts: VecDeque::from([3, 3]),
            subauthority_rids: VecDeque::from([0x1000, 0x2000]),
            ..FakeCursorState::default()
        }));
        let mut lower = WindowsCursorPlatform::with_api(Rc::new(FakeCursorSystemApi {
            state: Rc::clone(&lower_state),
        }));
        assert!(!lower.foreground_is_higher_integrity(&mut detail));
        assert_eq!(detail, "pid=23 integrity=0x1000 own=0x2000");

        let zero_state = Rc::new(RefCell::new(FakeCursorState {
            foreground: 1,
            window_pid: 24,
            process_results: VecDeque::from([(12, 0)]),
            current_process: 22,
            token_results: VecDeque::from([(0, 5)]),
            ..FakeCursorState::default()
        }));
        let mut zero = WindowsCursorPlatform::with_api(Rc::new(FakeCursorSystemApi {
            state: Rc::clone(&zero_state),
        }));
        assert!(zero.foreground_is_higher_integrity(&mut detail));
        assert_eq!(detail, "pid=24 integrity=0x0 own=0x0");
    }

    #[test]
    fn token_integrity_rejects_every_missing_or_malformed_storage_stage() {
        let run = |configure: fn(&mut FakeCursorState)| {
            let state = Rc::new(RefCell::new(FakeCursorState::default()));
            configure(&mut state.borrow_mut());
            let api = FakeCursorSystemApi {
                state: Rc::clone(&state),
            };
            (process_integrity_with(&api, 1 as HANDLE), state)
        };

        let (value, state) = run(|state| state.token_results.push_back((0, 5)));
        assert_eq!(value, 0);
        assert!(state.borrow().closed_handles.is_empty());

        let (value, state) = run(|state| {
            state.token_results.push_back((10, 0));
            state.token_sizes.push_back(0);
        });
        assert_eq!(value, 0);
        assert_eq!(state.borrow().closed_handles, vec![10]);

        let (value, state) = run(|state| {
            state.token_results.push_back((11, 0));
            state.token_sizes.push_back(1);
            state.token_integrities.push_back((false, Vec::new()));
        });
        assert_eq!(value, 0);
        assert_eq!(state.borrow().closed_handles, vec![11]);

        let (value, _) = run(|state| {
            state.token_results.push_back((12, 0));
            state.token_sizes.push_back(1);
            state.token_integrities.push_back((true, vec![0; 1]));
        });
        assert_eq!(value, 0);

        let (value, _) = run(|state| {
            state.token_results.push_back((13, 0));
            state.token_sizes.push_back(1);
            state.token_integrities.push_back((true, token_storage(0)));
        });
        assert_eq!(value, 0);

        let (value, _) = run(|state| {
            state.token_results.push_back((14, 0));
            state.token_sizes.push_back(1);
            state.token_integrities.push_back((true, token_storage(40)));
            state.null_count_pointer = true;
        });
        assert_eq!(value, 0);

        let (value, _) = run(|state| {
            state.token_results.push_back((15, 0));
            state.token_sizes.push_back(1);
            state.token_integrities.push_back((true, token_storage(41)));
            state.subauthority_counts.push_back(0);
        });
        assert_eq!(value, 0);

        let (value, _) = run(|state| {
            state.token_results.push_back((16, 0));
            state.token_sizes.push_back(1);
            state.token_integrities.push_back((true, token_storage(42)));
            state.subauthority_counts.push_back(2);
            state.null_subauthority_pointer = true;
        });
        assert_eq!(value, 0);

        let (value, state) = run(|state| {
            state.token_results.push_back((17, 0));
            state.token_sizes.push_back(1);
            state.token_integrities.push_back((true, token_storage(43)));
            state.subauthority_counts.push_back(4);
            state.subauthority_rids.push_back(0x4000);
        });
        assert_eq!(value, 0x4000);
        assert_eq!(state.borrow().subauthority_queries, vec![(43, 3)]);
    }

    #[test]
    fn system_cursor_adapter_executes_real_desktop_process_cursor_topology_and_sid_paths() {
        let api = SystemCursorSystemApi;
        let desktop = api.open_input_desktop();
        api.close_desktop(desktop);
        let foreground = api.foreground_window();
        let _ = api.window_process_id(foreground);

        let (process, _) = api.open_process(unsafe { GetCurrentProcessId() });
        assert!(!process.is_null());
        let (named, path) = api.process_name(process);
        assert!(named);
        assert!(!path.is_empty());
        api.close_handle(process);
        let _ = api.process_name(ptr::null_mut());

        let current = api.current_process();
        let _ = process_integrity_with(&api, current);
        let (failed_token, _) = api.open_process_token(ptr::null_mut());
        assert!(failed_token.is_null());
        let _ = api.token_buffer_size(ptr::null_mut());
        let _ = api.token_integrity(ptr::null_mut(), 1);

        let (token, _) = api.open_process_token(current);
        assert!(!token.is_null());
        let needed = api.token_buffer_size(token);
        assert_ne!(needed, 0);
        let (read, storage) = api.token_integrity(token, needed);
        assert!(read);
        let label =
            unsafe { ptr::read_unaligned(storage.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()) };
        let sid = label.Label.Sid;
        let count = api.subauthority_count_pointer(sid);
        assert!(!count.is_null());
        let rid = api.subauthority_pointer(sid, u32::from(unsafe { *count } - 1));
        assert!(!rid.is_null());
        let _ = unsafe { *rid };
        api.close_handle(token);

        let (_, x, y) = api.cursor_position();
        let _ = api.set_cursor(x, y);
        let _ = api.cursor_position();
        let (_, monitors) = api.monitors();
        assert!(!monitors.is_empty());
        let _ = api.primary_monitor();

        let mut displays = DisplayList::default();
        let mut rect = RECT {
            left: -10,
            top: 20,
            right: 30,
            bottom: 50,
        };
        let context = (&mut displays as *mut DisplayList) as LPARAM;
        assert_eq!(
            unsafe { collect_monitor(1 as HMONITOR, ptr::null_mut(), ptr::null_mut(), context) },
            1
        );
        assert_eq!(
            unsafe { collect_monitor(2 as HMONITOR, ptr::null_mut(), &mut rect, 0,) },
            1
        );
        assert_eq!(
            unsafe { collect_monitor(3 as HMONITOR, ptr::null_mut(), &mut rect, context,) },
            1
        );
        assert_eq!(displays.monitors.len(), 1);
        assert_eq!(
            displays.monitors[0].1,
            DhDisplayRect {
                x: -10,
                y: 20,
                width: 40,
                height: 30,
            }
        );
    }

    #[test]
    fn clipboard_owner_names_cover_unowned_vanished_unnamed_and_path_cases() {
        let state = Rc::new(RefCell::new(FakeCursorState {
            window_pid: 77,
            process_results: VecDeque::from([(0, 5), (12, 0), (13, 0)]),
            process_names: HashMap::from([
                (12, (false, Vec::new())),
                (
                    13,
                    (
                        true,
                        r"C:\Tools\deskhop-helper.exe"
                            .encode_utf16()
                            .collect::<Vec<_>>(),
                    ),
                ),
            ]),
            ..FakeCursorState::default()
        }));
        let api = FakeCursorSystemApi {
            state: Rc::clone(&state),
        };

        assert_eq!(
            clipboard_owner_name_with(ptr::null_mut(), &api),
            "no program (the clipboard has no owner)"
        );
        assert_eq!(clipboard_owner_name_with(1 as HWND, &api), "pid 77");
        assert_eq!(clipboard_owner_name_with(1 as HWND, &api), "pid 77");
        assert_eq!(
            clipboard_owner_name_with(1 as HWND, &api),
            "deskhop-helper.exe"
        );
        assert_eq!(state.borrow().closed_handles, vec![12, 13]);

        let _ = clipboard_owner_name();
        let (clipboard, _, _, _) = fake_clipboard(|_| {});
        let _ = clipboard.slow_read_owner();
    }

    #[test]
    fn dpapi_boundary_copies_protects_checks_results_zeroes_plaintext_and_frees_outputs() {
        let state = Rc::new(RefCell::new(FakeDpapiState {
            protect_results: VecDeque::from([
                (1, Some(b"sealed".to_vec())),
                (0, Some(b"ignored".to_vec())),
                (1, None),
            ]),
            unprotect_results: VecDeque::from([
                (1, Some(b"secret".to_vec())),
                (0, Some(b"ignored".to_vec())),
                (1, None),
            ]),
            ..FakeDpapiState::default()
        }));
        let api = FakeDpapiApi {
            state: Rc::clone(&state),
        };

        assert_eq!(protect_data_with(&api, b"plain", None), None);
        assert!(state.borrow().lengths.is_empty());
        assert_eq!(
            protect_data_with(&api, b"plain", Some(5)),
            Some(b"sealed".to_vec())
        );
        assert_eq!(protect_data_with(&api, b"plain", Some(5)), None);
        assert_eq!(protect_data_with(&api, b"plain", Some(5)), None);
        assert_eq!(
            state.borrow().lengths,
            vec![(true, 5), (true, 5), (true, 5)]
        );

        assert_eq!(unprotect_data_with(&api, b"blob", None), None);
        assert_eq!(
            unprotect_data_with(&api, b"blob", Some(4)),
            Some(b"secret".to_vec())
        );
        assert_eq!(unprotect_data_with(&api, b"blob", Some(4)), None);
        assert_eq!(unprotect_data_with(&api, b"blob", Some(4)), None);
        assert_eq!(
            state.borrow().lengths,
            vec![
                (true, 5),
                (true, 5),
                (true, 5),
                (false, 4),
                (false, 4),
                (false, 4),
            ]
        );
        assert_eq!(state.borrow().outputs[2], vec![0; 6]);
        assert_eq!(state.borrow().freed.len(), 2);
    }

    #[test]
    fn dpapi_and_bcrypt_system_adapters_round_trip_real_windows_data() {
        let mut protection = DpapiProtection;
        let protected = protection
            .protect(b"adapter secret")
            .expect("DPAPI protects");
        assert_ne!(protected, b"adapter secret");
        assert_eq!(
            protection.unprotect(&protected).as_deref(),
            Some(&b"adapter secret"[..])
        );
        assert!(protection.unprotect(b"not a DPAPI blob").is_none());

        let mut random = BcryptRandom;
        let mut output = [0u8; 32];
        assert!(random.fill(&mut output));
        assert!(output.iter().any(|byte| *byte != 0));
    }

    #[test]
    fn random_boundary_rejects_oversized_requests_and_propagates_provider_failures() {
        let state = Rc::new(RefCell::new(FakeRandomState {
            results: VecDeque::from([true, false]),
            ..FakeRandomState::default()
        }));
        let api = FakeRandomApi {
            state: Rc::clone(&state),
        };
        let mut output = [0u8; 4];

        assert!(!random_fill_with(&api, &mut output, None));
        assert!(state.borrow().lengths.is_empty());
        assert!(random_fill_with(&api, &mut output, Some(4)));
        assert_eq!(output, [0x5a; 4]);
        assert!(!random_fill_with(&api, &mut output, Some(4)));
        assert_eq!(state.borrow().lengths, vec![4, 4]);
    }

    #[test]
    fn cng_constructor_and_seal_handle_open_mode_key_and_output_failures() {
        let open_failed = Rc::new(RefCell::new(FakeCngState {
            opened: VecDeque::from([0]),
            set_results: VecDeque::from([true]),
            ..FakeCngState::default()
        }));
        assert!(
            CngAeadProvider::with_api(Rc::new(FakeCngApi {
                state: Rc::clone(&open_failed),
            }))
            .is_none()
        );
        assert!(open_failed.borrow().set_calls.is_empty());

        let mode_failed = Rc::new(RefCell::new(FakeCngState {
            opened: VecDeque::from([10]),
            set_results: VecDeque::from([false]),
            ..FakeCngState::default()
        }));
        assert!(
            CngAeadProvider::with_api(Rc::new(FakeCngApi {
                state: Rc::clone(&mode_failed),
            }))
            .is_none()
        );
        assert_eq!(mode_failed.borrow().closed, vec![10]);

        let state = Rc::new(RefCell::new(FakeCngState {
            opened: VecDeque::from([12]),
            set_results: VecDeque::from([true]),
            generated: VecDeque::from([0, 20, 21, 22]),
            encrypt_results: VecDeque::from([(false, 5), (true, 2), (true, 5)]),
            ..FakeCngState::default()
        }));
        let mut provider = CngAeadProvider::with_api(Rc::new(FakeCngApi {
            state: Rc::clone(&state),
        }))
        .expect("the fake algorithm opens");
        let key = [7u8; 32];
        let nonce = [8u8; 12];
        let mut tag = [0u8; 16];

        assert!(!provider.seal(&key, &nonce, b"aad", b"plain", &mut [0; 4], &mut tag));
        assert!(state.borrow().generated_keys.is_empty());
        assert!(!provider.seal(&key, &nonce, b"aad", b"plain", &mut [0; 5], &mut tag));
        assert!(!provider.seal(&key, &nonce, b"aad", b"plain", &mut [0; 5], &mut tag));
        assert!(!provider.seal(&key, &nonce, b"aad", b"plain", &mut [0; 5], &mut tag));

        let mut empty_aad_tag = [0u8; 16];
        let empty_aad = authenticated_mode_info(&nonce, &[], &mut empty_aad_tag);
        assert!(empty_aad.pbAuthData.is_null());
        let nonempty_aad = authenticated_mode_info(&nonce, b"aad", &mut empty_aad_tag);
        assert_eq!(nonempty_aad.pbAuthData, b"aad".as_ptr().cast_mut());

        let mut ciphertext = [0u8; 5];
        assert!(provider.seal(&key, &nonce, b"aad", b"plain", &mut ciphertext, &mut tag));
        assert_eq!(&ciphertext[..5], &[0xab; 5]);
        assert_eq!(tag, [0xcd; 16]);
        assert_eq!(state.borrow().destroyed, vec![20, 21, 22]);
        assert_eq!(
            state.borrow().encrypt_calls.last(),
            Some(&(22, b"aad".to_vec(), b"plain".to_vec()))
        );
        assert_eq!(state.borrow().generated_keys, vec![key; 4]);

        drop(provider);
        assert_eq!(state.borrow().closed, vec![12]);
    }

    #[test]
    fn cng_open_rejects_short_outputs_and_zeroes_authentication_failures() {
        let state = Rc::new(RefCell::new(FakeCngState {
            opened: VecDeque::from([13]),
            set_results: VecDeque::from([true]),
            generated: VecDeque::from([0, 30, 31, 32]),
            decrypt_results: VecDeque::from([(false, 6), (true, 2), (true, 6)]),
            ..FakeCngState::default()
        }));
        let mut provider = CngAeadProvider::with_api(Rc::new(FakeCngApi {
            state: Rc::clone(&state),
        }))
        .expect("the fake algorithm opens");
        let key = [9u8; 32];
        let nonce = [4u8; 12];
        let tag = [5u8; 16];

        assert!(!provider.open(&key, &nonce, b"aad", b"cipher", &tag, &mut [0; 5]));
        assert!(state.borrow().generated_keys.is_empty());

        let mut plaintext = [0xaa; 6];
        assert!(!provider.open(&key, &nonce, b"aad", b"cipher", &tag, &mut plaintext));
        assert_eq!(state.borrow().destroyed, Vec::<usize>::new());

        assert!(!provider.open(&key, &nonce, b"aad", b"cipher", &tag, &mut plaintext));
        assert_eq!(plaintext, [0; 6]);

        assert!(!provider.open(&key, &nonce, b"aad", b"cipher", &tag, &mut plaintext));
        assert_eq!(plaintext, [0; 6]);
        assert_eq!(state.borrow().destroyed, vec![30, 31]);

        assert!(provider.open(&key, &nonce, b"aad", b"cipher", &tag, &mut plaintext));
        assert_eq!(plaintext, [0xee; 6]);
        assert_eq!(state.borrow().destroyed, vec![30, 31, 32]);
        assert_eq!(state.borrow().decrypt_calls.len(), 3);
    }

    #[test]
    fn system_cng_round_trips_and_rejects_a_modified_tag_without_output() {
        let mut provider = CngAeadProvider::new().expect("Windows CNG has AES-GCM");
        let key = [0x11; 32];
        let nonce = [0x22; 12];
        let plaintext = b"sealed through CNG";
        let mut ciphertext = vec![0u8; plaintext.len()];
        let mut tag = [0u8; 16];
        assert!(provider.seal(&key, &nonce, b"aad", plaintext, &mut ciphertext, &mut tag));
        let mut recovered = vec![0u8; plaintext.len()];
        assert!(provider.open(&key, &nonce, b"aad", &ciphertext, &tag, &mut recovered));
        assert_eq!(recovered, plaintext);

        tag[0] ^= 1;
        recovered.fill(0xaa);
        assert!(!provider.open(&key, &nonce, b"aad", &ciphertext, &tag, &mut recovered));
        assert!(recovered.iter().all(|byte| *byte == 0));

        let api = SystemCngApi;
        assert!(!api.set_gcm(0));
        api.close_algorithm(0);
        assert_eq!(api.generate_key(0, &key), 0);
        api.destroy_key(0);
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
        let queried = std::cell::Cell::new(false);
        let available = |_| {
            queried.set(true);
            true
        };
        assert!(available(0));
        queried.set(false);
        let result = open_and_query_snapshot_formats(0xC000, true, || None, available);

        assert_eq!(result, None);
        assert!(!queried.get());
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
        assert!(windows_wire_report(&[0; 63], 65).is_err());
        assert!(windows_wire_report(&[0; 64], 64).is_err());
    }

    #[test]
    fn hid_backend_reports_discovery_failures_and_describes_each_collection() {
        let failed_state = Rc::new(RefCell::new(FakeHidState {
            sets: VecDeque::from([(-1, 123)]),
            ..FakeHidState::default()
        }));
        let mut failed = WinHidBackend::with_api(Rc::new(FakeHidSystemApi {
            state: Rc::clone(&failed_state),
        }));
        assert_eq!(
            failed.enumerate().unwrap_err(),
            "SetupDiGetClassDevsW: win32 error 123"
        );

        let minimum = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        let invalid_no_nul = hid_detail_words("unterminated", false);
        let path = r"\?\hid#vid_1209&pid_d35c#channel";
        let valid_words = hid_detail_words(path, true);
        let valid_size = hid_detail_size(valid_words.len());
        let state = Rc::new(RefCell::new(FakeHidState {
            sets: VecDeque::from([(41, 0)]),
            enumerations: VecDeque::from(vec![true; 9]),
            detail_sizes: VecDeque::from([
                0,
                minimum - 1,
                valid_size,
                hid_detail_size(invalid_no_nul.len()),
                valid_size,
                valid_size,
                valid_size,
                valid_size,
                valid_size,
            ]),
            interface_details: VecDeque::from([
                (false, None),
                (true, Some(invalid_no_nul)),
                (true, Some(valid_words.clone())),
                (true, Some(valid_words.clone())),
                (true, Some(valid_words.clone())),
                (true, Some(valid_words.clone())),
                (true, Some(valid_words.clone())),
                (true, Some(valid_words)),
            ]),
            create_files: VecDeque::from([
                (INVALID_HANDLE_VALUE as usize, 2),
                (105, 0),
                (106, 0),
                (107, 0),
                (108, 0),
            ]),
            attributes: VecDeque::from([
                (false, 0, 0),
                (true, 0x1209, 0xD35C),
                (true, 0x1209, 0xD35C),
                (true, 0x1209, 0xD35C),
            ]),
            preparsed: VecDeque::from([false, true, true]),
            caps: VecDeque::from([(false, HIDP_CAPS::default()), (true, fake_hid_caps())]),
            serials: VecDeque::from([vec![
                u16::from(b's'),
                u16::from(b'e'),
                u16::from(b'r'),
                u16::from(b'i'),
                u16::from(b'a'),
                u16::from(b'l'),
            ]]),
            ..FakeHidState::default()
        }));
        let mut backend = WinHidBackend::with_api(Rc::new(FakeHidSystemApi {
            state: Rc::clone(&state),
        }));
        let interfaces = backend.enumerate().expect("enumeration succeeds");

        assert_eq!(interfaces, vec![fake_hid_interface(path)]);
        assert_eq!(state.borrow().closed_sets, vec![41]);
        assert_eq!(state.borrow().closed_handles, vec![105, 106, 107, 108]);
        assert_eq!(state.borrow().freed_preparsed, vec![0x55, 0x55]);
    }

    #[test]
    fn hid_backend_opens_exclusively_warns_and_reuses_a_held_handle() {
        let state = Rc::new(RefCell::new(FakeHidState {
            sets: VecDeque::from([(42, 0)]),
            enumerations: VecDeque::from([true]),
            detail_sizes: VecDeque::from([hid_detail_size(
                hid_detail_words(r"\?\hid#channel", true).len(),
            )]),
            interface_details: VecDeque::from([(
                true,
                Some(hid_detail_words(r"\?\hid#channel", true)),
            )]),
            create_files: VecDeque::from([(100, 0)]),
            events: VecDeque::from([(200, 0)]),
            input_buffers: VecDeque::from([(false, 87)]),
            attributes: VecDeque::from([(true, 0x1209, 0xD35C)]),
            preparsed: VecDeque::from([true]),
            caps: VecDeque::from([(true, fake_hid_caps())]),
            serials: VecDeque::from([vec![u16::from(b's'), u16::from(b'e')]]),
            ..FakeHidState::default()
        }));
        let mut backend = WinHidBackend::with_api(Rc::new(FakeHidSystemApi {
            state: Rc::clone(&state),
        }));
        let mut channel = backend
            .open(&fake_hid_interface(r"\?\hid#channel"))
            .expect("the channel opens");

        assert_eq!(channel.wait_handle(), Some(200));
        assert_eq!(
            channel.take_open_warnings(),
            vec!["could not deepen the input report buffer: win32 error 87"]
        );
        assert!(channel.take_open_warnings().is_empty());
        assert_eq!(
            state.borrow().create_file_calls,
            vec![(
                r"\?\hid#channel".to_owned(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                FILE_FLAG_OVERLAPPED,
            )]
        );

        let interfaces = backend
            .enumerate()
            .expect("held-channel discovery succeeds");
        assert_eq!(interfaces.len(), 1);
        assert_eq!(interfaces[0].serial, "se");
        assert_eq!(state.borrow().create_file_calls.len(), 1);
        assert!(state.borrow().closed_handles.is_empty());

        drop(channel);
        assert_eq!(state.borrow().close_calls_ordered, vec![200, 100]);
        assert!(backend.held.borrow().is_empty());
    }

    #[test]
    fn hid_open_preserves_removal_sharing_event_and_cleanup_failures() {
        let state = Rc::new(RefCell::new(FakeHidState {
            create_files: VecDeque::from([
                (INVALID_HANDLE_VALUE as usize, ERROR_DEVICE_NOT_CONNECTED),
                (
                    INVALID_HANDLE_VALUE as usize,
                    windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION,
                ),
                (10, 0),
            ]),
            events: VecDeque::from([(0, 77)]),
            ..FakeHidState::default()
        }));
        let mut backend = WinHidBackend::with_api(Rc::new(FakeHidSystemApi {
            state: Rc::clone(&state),
        }));
        let interface = fake_hid_interface(r"\?\hid#channel");

        assert_eq!(
            backend.open(&interface).err().unwrap(),
            "open failed: the device is no longer there: win32 error 1167"
        );
        assert_eq!(
            backend.open(&interface).err().unwrap(),
            "exclusive open refused: win32 error 32"
        );
        assert_eq!(
            backend.open(&interface).err().unwrap(),
            "could not create a read event: win32 error 77"
        );
        assert_eq!(state.borrow().closed_handles, vec![10]);
        assert!(backend.held.borrow().is_empty());
    }

    #[test]
    fn hid_channel_reads_immediate_pending_short_oversized_failed_and_canceled_reports() {
        let mut immediate = vec![0u8; 65];
        immediate[0] = 0;
        immediate[1..].copy_from_slice(&(1u8..=64).collect::<Vec<_>>());
        let (_backend, mut channel, state) = open_fake_hid_channel(|state| {
            state.reads = VecDeque::from([
                FakeHidRead {
                    ok: true,
                    error: 0,
                    bytes: immediate,
                    reported: None,
                    completion: Some((true, 65, 0)),
                },
                FakeHidRead {
                    ok: false,
                    error: ERROR_IO_PENDING,
                    bytes: vec![0; 65],
                    reported: Some(66),
                    completion: Some((true, 66, 0)),
                },
                FakeHidRead {
                    ok: false,
                    error: ERROR_IO_PENDING,
                    bytes: vec![0],
                    reported: Some(1),
                    completion: Some((true, 1, 0)),
                },
                FakeHidRead {
                    ok: false,
                    error: ERROR_IO_PENDING,
                    bytes: vec![0; 65],
                    reported: Some(66),
                    completion: Some((true, 66, 0)),
                },
                FakeHidRead {
                    ok: false,
                    error: 5,
                    bytes: vec![0; 65],
                    reported: None,
                    completion: None,
                },
                FakeHidRead {
                    ok: false,
                    error: ERROR_IO_PENDING,
                    bytes: vec![0; 65],
                    reported: Some(65),
                    completion: Some((true, 65, 0)),
                },
            ]);
            state.wait_results = VecDeque::from([true, false, false, true, true, true, false]);
        });

        assert_eq!(
            channel
                .poll_report(17)
                .expect("the immediate report arrives"),
            Some((1u8..=64).collect())
        );
        assert_eq!(channel.poll_report(17).expect("first wait times out"), None);
        assert_eq!(channel.poll_report(17).expect("read stays pending"), None);
        assert_eq!(
            channel.poll_report(17).unwrap_err(),
            "HID read returned 66 bytes into a 65-byte buffer"
        );
        assert_eq!(
            channel.poll_report(17).expect("a report ID alone is empty"),
            Some(Vec::new())
        );
        assert_eq!(
            channel.poll_report(17).unwrap_err(),
            "HID read returned 66 bytes into a 65-byte buffer"
        );
        assert_eq!(
            channel.poll_report(17).unwrap_err(),
            "ReadFile: win32 error 5"
        );
        assert_eq!(
            channel.poll_report(17).expect("the last wait times out"),
            None
        );
        drop(channel);

        let state = state.borrow();
        assert_eq!(state.reset_events.len(), 6);
        assert_eq!(state.canceled.len(), 1);
        assert_eq!(state.canceled[0].0, 100);
        assert_eq!(state.close_calls_ordered, vec![10, 100]);
    }

    #[test]
    fn hid_channel_writes_immediate_pending_failed_short_and_timed_out_reports() {
        let report: Vec<u8> = (0u8..64).collect();
        let (_backend, mut channel, state) = open_fake_hid_channel(|state| {
            state.events.extend([
                (0, 77),
                (400, 0),
                (401, 0),
                (402, 0),
                (403, 0),
                (404, 0),
                (405, 0),
            ]);
            state.writes = VecDeque::from([
                FakeHidWrite {
                    result: (false, 5, 0),
                    completion: None,
                },
                FakeHidWrite {
                    result: (true, 0, 64),
                    completion: None,
                },
                FakeHidWrite {
                    result: (true, 0, 65),
                    completion: None,
                },
                FakeHidWrite {
                    result: (false, ERROR_IO_PENDING, 0),
                    completion: Some((true, 65, 995)),
                },
                FakeHidWrite {
                    result: (false, ERROR_IO_PENDING, 0),
                    completion: Some((false, 0, 6)),
                },
                FakeHidWrite {
                    result: (false, ERROR_IO_PENDING, 0),
                    completion: Some((true, 65, 0)),
                },
            ]);
            state.wait_results = VecDeque::from([false, true, true]);
        });

        assert_eq!(
            channel.write_report(&report, 9).unwrap_err(),
            "CreateEventW: win32 error 77"
        );
        assert_eq!(
            channel.write_report(&report, 9).unwrap_err(),
            "WriteFile: win32 error 5"
        );
        assert_eq!(
            channel.write_report(&report, 9).unwrap_err(),
            "WriteFile wrote 64 of 65 bytes"
        );
        channel
            .write_report(&report, 9)
            .expect("the immediate write succeeds");
        assert_eq!(
            channel.write_report(&report, 9).unwrap_err(),
            "WriteFile: win32 error 995"
        );
        assert_eq!(
            channel.write_report(&report, 9).unwrap_err(),
            "WriteFile: win32 error 6"
        );
        channel
            .write_report(&report, 9)
            .expect("the pending write completes");
        drop(channel);

        let state = state.borrow();
        assert_eq!(state.canceled.len(), 1);
        assert_eq!(state.canceled[0].0, 100);
        assert_eq!(
            state.close_calls_ordered,
            vec![400, 401, 402, 403, 404, 405, 10, 100]
        );
        assert_eq!(state.write_calls.len(), 6);
        assert!(state.write_calls.iter().all(|(handle, wire)| {
            *handle == 100 && wire.len() == 65 && wire[0] == 0 && wire[1..] == report
        }));
    }

    #[test]
    fn hid_channel_handles_missing_fake_io_and_stale_owned_handles() {
        let (_backend, mut no_read, no_read_state) = open_fake_hid_channel(|_| {});
        assert_eq!(
            no_read.poll_report(5).unwrap_err(),
            "ReadFile: win32 error 0"
        );
        assert!(no_read_state.borrow().reads.is_empty());

        let (_backend, mut failed_completion, failed_state) = open_fake_hid_channel(|state| {
            state.reads.push_back(FakeHidRead {
                ok: false,
                error: ERROR_IO_PENDING,
                bytes: vec![0; 65],
                reported: None,
                completion: Some((false, 0, 5)),
            });
            state.wait_results.push_back(true);
        });
        assert_eq!(
            failed_completion.poll_report(5).unwrap_err(),
            "GetOverlappedResult: win32 error 5"
        );
        assert_eq!(failed_state.borrow().wait_calls, vec![(10, 5)]);

        let mut small_interface = fake_hid_interface(r"\?\hid#small");
        small_interface.output_report_bytes = 64;
        let (_backend, mut undersized, _) =
            open_fake_hid_channel_with_interface(small_interface, |_| {});
        assert_eq!(
            undersized.write_report(&[0; 64], 5).unwrap_err(),
            "the channel declares an 64-byte output report, too small for a 65-byte report"
        );

        let (_backend, mut no_write, no_write_state) = open_fake_hid_channel(|state| {
            state.events.push_back((11, 0));
        });
        assert_eq!(
            no_write.write_report(&[0; 64], 5).unwrap_err(),
            "WriteFile: win32 error 0"
        );
        assert!(no_write_state.borrow().writes.is_empty());

        let (backend, channel, _) = open_fake_hid_channel(|_| {});
        backend
            .held
            .borrow_mut()
            .insert(r"\?\hid#channel".to_owned(), 999);
        drop(channel);
        assert_eq!(
            backend.held.borrow().get(r"\?\hid#channel").copied(),
            Some(999)
        );
    }

    #[test]
    fn system_hid_adapter_executes_real_discovery_lookup_io_and_default_enumeration() {
        let api = SystemHidApi;
        let (set, _) = api.open_set();
        let mut interface = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        api.enumerate_interface(set, 0, &mut interface);
        let needed = api.detail_size(set, &interface);
        let mut detail_storage = [0u64; 8];
        let detail = detail_storage
            .as_mut_ptr()
            .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        api.interface_detail(set, &interface, detail, needed);
        api.close_set(set);

        let invalid = INVALID_HANDLE_VALUE;
        let (opened, _) = api.create_file(r"Z:\deskhop-no-such-hid", 0, 0, 0);
        assert_eq!(opened, INVALID_HANDLE_VALUE);
        assert!(!api.attributes(invalid).0);
        let mut preparsed = 0;
        assert!(!api.get_preparsed(invalid, &mut preparsed));
        assert!(api.serial(invalid).is_empty());
        assert!(!api.set_input_buffers(invalid, 512).0);

        let (event, _) = api.create_event();
        assert!(!event.is_null());
        let _ = api.reset_event(event);
        assert!(!api.wait_event(event, 0));
        let mut overlapped = OVERLAPPED {
            hEvent: event,
            ..OVERLAPPED::default()
        };
        let mut buffer = [0u8; 65];
        assert!(!api.read_file(invalid, &mut buffer, &mut overlapped).0);
        assert!(!api.overlapped_result(invalid, &mut overlapped, false).0);
        api.cancel_io(invalid, &overlapped);
        assert!(!api.write_file(invalid, &[0; 65], &mut overlapped).0);
        api.close_handle(event);

        let mut backend = WinHidBackend::default();
        let _ = backend.enumerate();
    }

    #[test]
    fn malformed_utf8_text_is_converted_with_windows_replacement_characters() {
        assert_eq!(utf8_to_wide(&[]), Some(Vec::new()));
        assert_eq!(checked_utf8_length(i32::MAX as usize + 1), None);
        assert_eq!(
            utf8_to_wide(&[b'a', 0xff, b'b']),
            Some(vec![u16::from(b'a'), 0xfffd, u16::from(b'b')])
        );
        assert_eq!(utf8_to_wide_with(b"a", |_, _, _| 0), None);
        assert_eq!(
            utf8_to_wide_with(b"a", |length, output, _| {
                if output.is_null() { length } else { 0 }
            }),
            None
        );
    }

    #[test]
    fn empty_bundle_text_is_unavailable_so_the_picture_can_be_written_alone() {
        let clipboard = WinClipboard::new(ptr::null_mut());

        assert!(clipboard.write_bundle_text_block(&[]).is_none());
        clipboard.log("ignored by the default clipboard logger");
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

        let state = Rc::new(RefCell::new(FakeHidState {
            interface_details: VecDeque::from([(true, Some(vec![0; minimum]))]),
            ..FakeHidState::default()
        }));
        let api = FakeHidSystemApi { state };
        let mut storage = vec![0u8; minimum];
        let interface = SP_DEVICE_INTERFACE_DATA::default();
        assert!(api.interface_detail(-1, &interface, storage.as_mut_ptr().cast(), minimum as u32,));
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
