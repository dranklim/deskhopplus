// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

//! Win32 adapters for the three-rung autostart ladder.

use std::ffi::c_void;
use std::iter;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::S_OK;
use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
use windows_sys::Win32::UI::Shell::{FOLDERID_Startup, SHGetKnownFolderPath};
use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};

use crate::autostart::AutostartPlatform;
use crate::autostart_ladder::{AUTOSTART_ARGUMENT, Mechanism};

const ENTRY_NAME: &str = "deskhopplus-helper";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);
const IID_ISHELL_LINK_W: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
const IID_IPERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);
const QUIET_COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
const QUIET_COMMAND_POLL: Duration = Duration::from_millis(10);

pub struct WinAutostartPlatform {
    entry_name: String,
}

impl Default for WinAutostartPlatform {
    fn default() -> Self {
        Self {
            entry_name: ENTRY_NAME.to_owned(),
        }
    }
}

impl WinAutostartPlatform {
    pub fn with_entry_name(entry_name: impl Into<String>) -> Self {
        Self {
            entry_name: entry_name.into(),
        }
    }
}

impl AutostartPlatform for WinAutostartPlatform {
    fn current_exe(&mut self) -> String {
        module_path()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn launched_by_autostart(&mut self) -> bool {
        std::env::args_os().any(|argument| argument == AUTOSTART_ARGUMENT)
    }

    fn write(&mut self, mechanism: Mechanism, exe: &str) -> bool {
        if exe.is_empty() {
            return false;
        }
        match mechanism {
            Mechanism::LogonTask => run_quietly(
                "schtasks.exe",
                &[
                    "/Create",
                    "/F",
                    "/SC",
                    "ONLOGON",
                    "/RL",
                    "LIMITED",
                    "/TN",
                    &self.entry_name,
                    "/TR",
                    &command_line(exe),
                ],
            ),
            Mechanism::RunKey => write_run_key(&self.entry_name, exe),
            Mechanism::StartupFolder => {
                startup_link_path().is_some_and(|path| write_startup_link(&path, exe))
            }
            Mechanism::None => false,
        }
    }

    fn reads_back(&mut self, mechanism: Mechanism, exe: &str) -> bool {
        match mechanism {
            Mechanism::LogonTask => {
                run_quietly("schtasks.exe", &["/Query", "/TN", &self.entry_name])
            }
            Mechanism::RunKey => read_run_key(&self.entry_name)
                .is_some_and(|value| same_path(&value, &command_line(exe))),
            Mechanism::StartupFolder => startup_link_path()
                .and_then(|path| link_target(&path))
                .is_some_and(|target| same_path(&target, exe)),
            Mechanism::None => false,
        }
    }

    fn remove(&mut self, mechanism: Mechanism) {
        match mechanism {
            Mechanism::LogonTask => {
                let _ = run_quietly("schtasks.exe", &["/Delete", "/F", "/TN", &self.entry_name]);
            }
            Mechanism::RunKey => remove_run_key(&self.entry_name),
            Mechanism::StartupFolder => {
                if let Some(path) = startup_link_path() {
                    let _ = std::fs::remove_file(path);
                }
            }
            Mechanism::None => {}
        }
    }
}

fn module_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

fn command_line(exe: &str) -> String {
    format!("\"{exe}\" {AUTOSTART_ARGUMENT}")
}

fn same_path(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(iter::once(0))
        .collect()
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(iter::once(0))
        .collect()
}

fn run_quietly(program: &str, arguments: &[&str]) -> bool {
    run_quietly_with_timeout(program, arguments, QUIET_COMMAND_TIMEOUT)
}

fn run_quietly_with_timeout(program: &str, arguments: &[&str], timeout: Duration) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(arguments)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if started.elapsed() < timeout => std::thread::sleep(QUIET_COMMAND_POLL),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn write_run_key(entry_name: &str, exe: &str) -> bool {
    let key_name = wide(RUN_KEY);
    let value_name = wide(entry_name);
    let value = wide(&command_line(exe));
    let mut key: HKEY = ptr::null_mut();
    let opened = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key_name.as_ptr(),
            0,
            ptr::null(),
            0,
            KEY_SET_VALUE,
            ptr::null(),
            &mut key,
            ptr::null_mut(),
        )
    };
    if opened != 0 {
        return false;
    }
    let written = unsafe {
        RegSetValueExW(
            key,
            value_name.as_ptr(),
            0,
            REG_SZ,
            value.as_ptr().cast::<u8>(),
            u32::try_from(value.len() * std::mem::size_of::<u16>()).unwrap_or(u32::MAX),
        )
    };
    unsafe {
        RegCloseKey(key);
    }
    written == 0
}

fn read_run_key(entry_name: &str) -> Option<String> {
    let key_name = wide(RUN_KEY);
    let value_name = wide(entry_name);
    let mut key: HKEY = ptr::null_mut();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            key_name.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    } != 0
    {
        return None;
    }
    let mut value = vec![0u16; 1024];
    let mut bytes = u32::try_from((value.len() - 1) * std::mem::size_of::<u16>()).ok()?;
    let mut kind: REG_VALUE_TYPE = 0;
    let read = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_ptr(),
            ptr::null_mut(),
            &mut kind,
            value.as_mut_ptr().cast::<u8>(),
            &mut bytes,
        )
    };
    unsafe {
        RegCloseKey(key);
    }
    if read != 0 || kind != REG_SZ {
        return None;
    }
    let length = usize::try_from(bytes / std::mem::size_of::<u16>() as u32).ok()?;
    let length = length.min(value.len());
    let end = value[..length]
        .iter()
        .position(|character| *character == 0)
        .unwrap_or(length);
    Some(String::from_utf16_lossy(&value[..end]))
}

fn remove_run_key(entry_name: &str) {
    let key_name = wide(RUN_KEY);
    let value_name = wide(entry_name);
    let mut key: HKEY = ptr::null_mut();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            key_name.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut key,
        )
    } == 0
    {
        unsafe {
            RegDeleteValueW(key, value_name.as_ptr());
            RegCloseKey(key);
        }
    }
}

fn startup_link_path() -> Option<PathBuf> {
    let mut folder: PWSTR = ptr::null_mut();
    let status =
        unsafe { SHGetKnownFolderPath(&FOLDERID_Startup, 0, ptr::null_mut(), &mut folder) };
    if status != S_OK || folder.is_null() {
        return None;
    }
    let mut length = 0usize;
    while unsafe { *folder.add(length) } != 0 {
        length += 1;
    }
    let path = PathBuf::from(String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(folder, length)
    }))
    .join(format!("{ENTRY_NAME}.lnk"));
    unsafe {
        CoTaskMemFree(folder.cast());
    }
    Some(path)
}

fn write_startup_link(link: &Path, exe: &str) -> bool {
    let Some(shell_link) = create_shell_link() else {
        return false;
    };
    let exe = wide(exe);
    let arguments = wide(AUTOSTART_ARGUMENT);
    let description = wide("DeskHopPlus Helper");
    if !call_shell_link_set_path(&shell_link, exe.as_ptr())
        || !call_shell_link_set_arguments(&shell_link, arguments.as_ptr())
        || !call_shell_link_set_description(&shell_link, description.as_ptr())
    {
        return false;
    }
    let Some(file) = shell_link.query(&IID_IPERSIST_FILE) else {
        return false;
    };
    let destination = wide_path(link);
    unsafe { call_persist_file_save(&file, destination.as_ptr(), 1) == S_OK }
}

fn link_target(link: &Path) -> Option<String> {
    let shell_link = create_shell_link()?;
    let file = shell_link.query(&IID_IPERSIST_FILE)?;
    let source = wide_path(link);
    if unsafe { call_persist_file_load(&file, source.as_ptr(), 0) } != S_OK {
        return None;
    }
    let mut target = vec![0u16; 32_768];
    if call_shell_link_get_path(&shell_link, target.as_mut_ptr(), target.len() as i32) != S_OK {
        return None;
    }
    let end = target
        .iter()
        .position(|character| *character == 0)
        .unwrap_or(target.len());
    Some(String::from_utf16_lossy(&target[..end]))
}

fn create_shell_link() -> Option<ComPointer> {
    let mut pointer = ptr::null_mut();
    let status = unsafe {
        CoCreateInstance(
            &CLSID_SHELL_LINK,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut pointer,
        )
    };
    (status == S_OK && !pointer.is_null()).then_some(ComPointer { pointer })
}

struct ComPointer {
    pointer: *mut c_void,
}

impl ComPointer {
    fn query(&self, interface: &GUID) -> Option<Self> {
        type QueryInterface =
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
        let vtable = unsafe { *self.pointer.cast::<*const *const c_void>() };
        let query = unsafe { *(vtable.cast::<QueryInterface>()) };
        let mut pointer = ptr::null_mut();
        let status = unsafe { query(self.pointer, interface, &mut pointer) };
        (status == S_OK && !pointer.is_null()).then_some(Self { pointer })
    }
}

impl Drop for ComPointer {
    fn drop(&mut self) {
        type Release = unsafe extern "system" fn(*mut c_void) -> u32;
        let vtable = unsafe { *self.pointer.cast::<*const *const c_void>() };
        let release = unsafe { *vtable.add(2).cast::<Release>() };
        unsafe {
            release(self.pointer);
        }
    }
}

type ShellLinkSetString = unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT;

unsafe fn call_shell_link_set_method(pointer: &ComPointer, slot: usize, value: PCWSTR) -> bool {
    let vtable = unsafe { *pointer.pointer.cast::<*const *const c_void>() };
    let method = unsafe { vtable.add(slot).cast::<ShellLinkSetString>().read() };
    unsafe { method(pointer.pointer, value) == S_OK }
}

fn call_shell_link_set_path(pointer: &ComPointer, value: PCWSTR) -> bool {
    unsafe { call_shell_link_set_method(pointer, 20, value) }
}

fn call_shell_link_set_description(pointer: &ComPointer, value: PCWSTR) -> bool {
    unsafe { call_shell_link_set_method(pointer, 7, value) }
}

fn call_shell_link_set_arguments(pointer: &ComPointer, value: PCWSTR) -> bool {
    unsafe { call_shell_link_set_method(pointer, 11, value) }
}

fn call_shell_link_get_path(pointer: &ComPointer, out: PWSTR, capacity: i32) -> HRESULT {
    type GetPath = unsafe extern "system" fn(*mut c_void, PWSTR, i32, *mut c_void, u32) -> HRESULT;
    let vtable = unsafe { *pointer.pointer.cast::<*const *const c_void>() };
    let method = unsafe { vtable.add(3).cast::<GetPath>().read() };
    unsafe { method(pointer.pointer, out, capacity, ptr::null_mut(), 0) }
}

type PersistFileMethod = unsafe extern "system" fn(*mut c_void, PCWSTR, u32) -> HRESULT;

unsafe fn call_persist_file_method(
    pointer: &ComPointer,
    slot: usize,
    path: PCWSTR,
    flags: u32,
) -> HRESULT {
    let vtable = unsafe { *pointer.pointer.cast::<*const *const c_void>() };
    let method = unsafe { vtable.add(slot).cast::<PersistFileMethod>().read() };
    unsafe { method(pointer.pointer, path, flags) }
}

unsafe fn call_persist_file_load(pointer: &ComPointer, path: PCWSTR, flags: u32) -> HRESULT {
    unsafe { call_persist_file_method(pointer, 5, path, flags) }
}

unsafe fn call_persist_file_save(pointer: &ComPointer, path: PCWSTR, remember: u32) -> HRESULT {
    unsafe { call_persist_file_method(pointer, 6, path, remember) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_commands_succeed_fail_and_are_killed_at_the_deadline() {
        assert!(run_quietly_with_timeout(
            "cmd.exe",
            &["/D", "/C", "exit", "0"],
            Duration::from_secs(5),
        ));
        assert!(!run_quietly_with_timeout(
            "cmd.exe",
            &["/D", "/C", "exit", "7"],
            Duration::from_secs(5),
        ));

        let started = Instant::now();
        assert!(!run_quietly_with_timeout(
            "ping.exe",
            &["-n", "11", "127.0.0.1"],
            Duration::from_millis(50),
        ));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the bounded command runner waited for the child instead of killing it"
        );
        assert!(!run_quietly_with_timeout(
            "definitely-not-a-deskhopplus-command.exe",
            &[],
            Duration::from_secs(5),
        ));
    }
}
