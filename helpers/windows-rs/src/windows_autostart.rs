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
        current_exe_from(module_path())
    }

    fn launched_by_autostart(&mut self) -> bool {
        launched_by_autostart_from(std::env::args_os())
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
            Mechanism::StartupFolder => {
                startup_folder_matches(startup_link_path(), exe, link_target)
            }
            Mechanism::None => false,
        }
    }

    fn remove(&mut self, mechanism: Mechanism) {
        match mechanism {
            Mechanism::LogonTask => {
                let _ = run_quietly("schtasks.exe", &["/Delete", "/F", "/TN", &self.entry_name]);
            }
            Mechanism::RunKey => remove_run_key(&self.entry_name),
            Mechanism::StartupFolder => remove_startup_link(startup_link_path()),
            Mechanism::None => {}
        }
    }
}

fn module_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

fn current_exe_from(path: Option<PathBuf>) -> String {
    path.map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn launched_by_autostart_from(arguments: impl IntoIterator<Item = std::ffi::OsString>) -> bool {
    arguments
        .into_iter()
        .any(|argument| argument == AUTOSTART_ARGUMENT)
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
    let Ok(child) = Command::new(program)
        .args(arguments)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    wait_for_child(child, timeout)
}

trait QuietChild {
    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>>;
    fn kill(&mut self) -> std::io::Result<()>;
    fn wait(&mut self) -> std::io::Result<std::process::ExitStatus>;
}

impl QuietChild for std::process::Child {
    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        std::process::Child::try_wait(self)
    }

    fn kill(&mut self) -> std::io::Result<()> {
        std::process::Child::kill(self)
    }

    fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        std::process::Child::wait(self)
    }
}

fn wait_for_child(mut child: impl QuietChild, timeout: Duration) -> bool {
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
    write_run_key_with(
        &key_name,
        &value_name,
        &value,
        |name, key| unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                name.as_ptr(),
                0,
                ptr::null(),
                0,
                KEY_SET_VALUE,
                ptr::null(),
                key,
                ptr::null_mut(),
            )
        },
        |key, name, value| unsafe {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast::<u8>(),
                u32::try_from(std::mem::size_of_val(value)).unwrap_or(u32::MAX),
            )
        },
        |key| unsafe {
            RegCloseKey(key);
        },
    )
}

fn write_run_key_with<C, S, X>(
    key_name: &[u16],
    value_name: &[u16],
    value: &[u16],
    mut create: C,
    mut set: S,
    mut close: X,
) -> bool
where
    C: FnMut(&[u16], &mut HKEY) -> u32,
    S: FnMut(HKEY, &[u16], &[u16]) -> u32,
    X: FnMut(HKEY),
{
    let mut key: HKEY = ptr::null_mut();
    if create(key_name, &mut key) != 0 {
        return false;
    }
    let written = set(key, value_name, value);
    close(key);
    written == 0
}

fn read_run_key(entry_name: &str) -> Option<String> {
    let key_name = wide(RUN_KEY);
    let value_name = wide(entry_name);
    read_run_key_with(
        &key_name,
        &value_name,
        |name, key| unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, name.as_ptr(), 0, KEY_QUERY_VALUE, key)
        },
        |key, name, value, bytes, kind| unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                ptr::null_mut(),
                kind,
                value.as_mut_ptr().cast::<u8>(),
                bytes,
            )
        },
        |key| unsafe {
            RegCloseKey(key);
        },
    )
}

fn read_run_key_with<O, Q, X>(
    key_name: &[u16],
    value_name: &[u16],
    mut open: O,
    mut query: Q,
    mut close: X,
) -> Option<String>
where
    O: FnMut(&[u16], &mut HKEY) -> u32,
    Q: FnMut(HKEY, &[u16], &mut [u16], &mut u32, &mut REG_VALUE_TYPE) -> u32,
    X: FnMut(HKEY),
{
    let mut key: HKEY = ptr::null_mut();
    if open(key_name, &mut key) != 0 {
        return None;
    }
    let mut value = vec![0u16; 1024];
    let mut bytes = ((value.len() - 1) * std::mem::size_of::<u16>()) as u32;
    let mut kind: REG_VALUE_TYPE = 0;
    let read = query(key, value_name, &mut value, &mut bytes, &mut kind);
    close(key);
    if read != 0 || kind != REG_SZ {
        return None;
    }
    let length = (bytes / std::mem::size_of::<u16>() as u32) as usize;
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
    remove_run_key_with(
        &key_name,
        &value_name,
        |name, key| unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, name.as_ptr(), 0, KEY_SET_VALUE, key)
        },
        |key, name| unsafe {
            RegDeleteValueW(key, name.as_ptr());
        },
        |key| unsafe {
            RegCloseKey(key);
        },
    );
}

fn remove_run_key_with<O, D, X>(
    key_name: &[u16],
    value_name: &[u16],
    mut open: O,
    mut delete: D,
    mut close: X,
) where
    O: FnMut(&[u16], &mut HKEY) -> u32,
    D: FnMut(HKEY, &[u16]),
    X: FnMut(HKEY),
{
    let mut key: HKEY = ptr::null_mut();
    if open(key_name, &mut key) == 0 {
        delete(key, value_name);
        close(key);
    }
}

fn startup_link_path() -> Option<PathBuf> {
    startup_link_path_with(|folder| unsafe {
        SHGetKnownFolderPath(&FOLDERID_Startup, 0, ptr::null_mut(), folder)
    })
}

fn startup_link_path_with<F>(mut known_folder: F) -> Option<PathBuf>
where
    F: FnMut(&mut PWSTR) -> HRESULT,
{
    let mut folder: PWSTR = ptr::null_mut();
    let status = known_folder(&mut folder);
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
    write_startup_link_from(create_shell_link(), link, exe)
}

fn write_startup_link_from(shell_link: Option<ComPointer>, link: &Path, exe: &str) -> bool {
    write_startup_link_with(
        shell_link,
        link,
        exe,
        (
            call_shell_link_set_path,
            call_shell_link_set_arguments,
            call_shell_link_set_description,
        ),
        |shell_link| shell_link.query(&IID_IPERSIST_FILE),
        |file, path| unsafe { call_persist_file_save(file, path, 1) },
    )
}

fn write_startup_link_with<P, A, D, Q, S>(
    shell_link: Option<ComPointer>,
    link: &Path,
    exe: &str,
    setters: (P, A, D),
    mut query: Q,
    mut save: S,
) -> bool
where
    P: FnMut(&ComPointer, PCWSTR) -> bool,
    A: FnMut(&ComPointer, PCWSTR) -> bool,
    D: FnMut(&ComPointer, PCWSTR) -> bool,
    Q: FnMut(&ComPointer) -> Option<ComPointer>,
    S: FnMut(&ComPointer, PCWSTR) -> HRESULT,
{
    let (mut set_path, mut set_arguments, mut set_description) = setters;
    let Some(shell_link) = shell_link else {
        return false;
    };
    let exe = wide(exe);
    let arguments = wide(AUTOSTART_ARGUMENT);
    let description = wide("DeskHopPlus Helper");
    if !set_path(&shell_link, exe.as_ptr())
        || !set_arguments(&shell_link, arguments.as_ptr())
        || !set_description(&shell_link, description.as_ptr())
    {
        return false;
    }
    let Some(file) = query(&shell_link) else {
        return false;
    };
    let destination = wide_path(link);
    save(&file, destination.as_ptr()) == S_OK
}

fn link_target(link: &Path) -> Option<String> {
    link_target_from(create_shell_link(), link)
}

fn link_target_from(shell_link: Option<ComPointer>, link: &Path) -> Option<String> {
    link_target_with(
        shell_link,
        link,
        |shell_link| shell_link.query(&IID_IPERSIST_FILE),
        |file, path| unsafe { call_persist_file_load(file, path, 0) },
        |shell_link, target| call_shell_link_get_path(shell_link, target, 32_768),
    )
}

fn startup_folder_matches(
    path: Option<PathBuf>,
    exe: &str,
    mut target_of: impl FnMut(&Path) -> Option<String>,
) -> bool {
    let Some(path) = path else {
        return false;
    };
    target_of(&path).is_some_and(|target| same_path(&target, exe))
}

fn remove_startup_link(path: Option<PathBuf>) {
    if let Some(path) = path {
        let _ = std::fs::remove_file(path);
    }
}

fn link_target_with<Q, L, G>(
    shell_link: Option<ComPointer>,
    link: &Path,
    mut query: Q,
    mut load: L,
    mut get_path: G,
) -> Option<String>
where
    Q: FnMut(&ComPointer) -> Option<ComPointer>,
    L: FnMut(&ComPointer, PCWSTR) -> HRESULT,
    G: FnMut(&ComPointer, PWSTR) -> HRESULT,
{
    let shell_link = shell_link?;
    let file = query(&shell_link)?;
    let source = wide_path(link);
    if load(&file, source.as_ptr()) != S_OK {
        return None;
    }
    let mut target = vec![0u16; 32_768];
    if get_path(&shell_link, target.as_mut_ptr()) != S_OK {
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
    com_pointer_from_result(status, pointer)
}

fn com_pointer_from_result(status: HRESULT, pointer: *mut c_void) -> Option<ComPointer> {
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
        com_pointer_from_result(status, pointer)
    }
}

impl Drop for ComPointer {
    fn drop(&mut self) {
        if self.pointer.is_null() {
            return;
        }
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
    use std::cell::Cell;
    use std::ffi::OsString;

    use windows_sys::Win32::System::Registry::REG_DWORD;

    use super::*;

    fn unique(prefix: &str) -> String {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("{prefix}-{}-{nonce}", std::process::id())
    }

    fn dummy_com() -> ComPointer {
        ComPointer {
            pointer: ptr::null_mut(),
        }
    }

    fn dummy_query(_: &ComPointer) -> Option<ComPointer> {
        Some(dummy_com())
    }

    fn no_persist_file(_: &ComPointer) -> Option<ComPointer> {
        None
    }

    fn unused_run_key_set(_: HKEY, _: &[u16], _: &[u16]) -> u32 {
        9
    }

    fn unused_run_key_query(
        _: HKEY,
        _: &[u16],
        _: &mut [u16],
        _: &mut u32,
        _: &mut REG_VALUE_TYPE,
    ) -> u32 {
        9
    }

    fn unused_run_key_delete(_: HKEY, _: &[u16]) {}

    fn unused_run_key_close(_: HKEY) {}

    struct FakeVtable([*const c_void; 21]);

    #[repr(C)]
    struct FakeCom {
        vtable: *const *const c_void,
        query_status: Cell<HRESULT>,
        query_pointer: Cell<*mut c_void>,
        set_status: Cell<HRESULT>,
        persist_status: Cell<HRESULT>,
        path_status: Cell<HRESULT>,
        releases: Cell<u32>,
        set_calls: Cell<u32>,
        persist_calls: Cell<u32>,
        path_calls: Cell<u32>,
    }

    unsafe extern "system" fn fake_query(
        pointer: *mut c_void,
        _: *const GUID,
        output: *mut *mut c_void,
    ) -> HRESULT {
        let fake = unsafe { &*pointer.cast::<FakeCom>() };
        unsafe {
            *output = fake.query_pointer.get();
        }
        fake.query_status.get()
    }

    unsafe extern "system" fn fake_release(pointer: *mut c_void) -> u32 {
        let fake = unsafe { &*pointer.cast::<FakeCom>() };
        fake.releases.set(fake.releases.get() + 1);
        0
    }

    unsafe extern "system" fn fake_set(pointer: *mut c_void, _: PCWSTR) -> HRESULT {
        let fake = unsafe { &*pointer.cast::<FakeCom>() };
        fake.set_calls.set(fake.set_calls.get() + 1);
        fake.set_status.get()
    }

    unsafe extern "system" fn fake_get(
        pointer: *mut c_void,
        output: PWSTR,
        _: i32,
        _: *mut c_void,
        _: u32,
    ) -> HRESULT {
        let fake = unsafe { &*pointer.cast::<FakeCom>() };
        fake.path_calls.set(fake.path_calls.get() + 1);
        unsafe {
            output.write(u16::from(b'X'));
            output.add(1).write(0);
        }
        fake.path_status.get()
    }

    unsafe extern "system" fn fake_persist(pointer: *mut c_void, _: PCWSTR, _: u32) -> HRESULT {
        let fake = unsafe { &*pointer.cast::<FakeCom>() };
        fake.persist_calls.set(fake.persist_calls.get() + 1);
        fake.persist_status.get()
    }

    fn fake_vtable() -> FakeVtable {
        let mut methods = [ptr::null(); 21];
        methods[0] = fake_query as *const () as *const c_void;
        methods[2] = fake_release as *const () as *const c_void;
        methods[3] = fake_get as *const () as *const c_void;
        methods[5] = fake_persist as *const () as *const c_void;
        methods[6] = fake_persist as *const () as *const c_void;
        methods[7] = fake_set as *const () as *const c_void;
        methods[11] = fake_set as *const () as *const c_void;
        methods[20] = fake_set as *const () as *const c_void;
        FakeVtable(methods)
    }

    fn fake_com(vtable: &FakeVtable) -> Box<FakeCom> {
        Box::new(FakeCom {
            vtable: vtable.0.as_ptr(),
            query_status: Cell::new(-1),
            query_pointer: Cell::new(ptr::null_mut()),
            set_status: Cell::new(S_OK),
            persist_status: Cell::new(S_OK),
            path_status: Cell::new(S_OK),
            releases: Cell::new(0),
            set_calls: Cell::new(0),
            persist_calls: Cell::new(0),
            path_calls: Cell::new(0),
        })
    }

    #[test]
    fn quiet_commands_succeed_fail_and_are_killed_at_the_deadline() {
        assert!(run_quietly("cmd.exe", &["/D", "/C", "exit", "0"]));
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

    #[test]
    fn a_failed_child_wait_is_killed_and_reaped() {
        struct FailingChild {
            killed: std::sync::Arc<std::sync::atomic::AtomicBool>,
            waited: std::sync::Arc<std::sync::atomic::AtomicBool>,
        }

        impl QuietChild for FailingChild {
            fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
                Err(std::io::Error::other("wait failed"))
            }

            fn kill(&mut self) -> std::io::Result<()> {
                self.killed
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(())
            }

            fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
                self.waited
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                Err(std::io::Error::other("wait failed"))
            }
        }

        let killed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let waited = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let child = FailingChild {
            killed: std::sync::Arc::clone(&killed),
            waited: std::sync::Arc::clone(&waited),
        };
        assert!(!wait_for_child(child, Duration::from_secs(1)));
        assert!(killed.load(std::sync::atomic::Ordering::Relaxed));
        assert!(waited.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn path_and_argument_helpers_preserve_the_autostart_contract() {
        assert_eq!(
            current_exe_from(Some(PathBuf::from(r"C:\Tools\helper.exe"))),
            r"C:\Tools\helper.exe"
        );
        assert_eq!(current_exe_from(None), "");
        assert_eq!(
            command_line(r"C:\Tools\helper.exe"),
            format!(r#""C:\Tools\helper.exe" {AUTOSTART_ARGUMENT}"#)
        );
        assert!(same_path("HELPER.EXE", "helper.exe"));
        assert!(!same_path("one.exe", "two.exe"));
        assert!(launched_by_autostart_from([
            OsString::from("helper.exe"),
            OsString::from(AUTOSTART_ARGUMENT)
        ]));
        assert!(!launched_by_autostart_from([OsString::from("helper.exe")]));
        assert_eq!(wide("A"), vec![u16::from(b'A'), 0]);
        assert_eq!(wide_path(Path::new("A")), vec![u16::from(b'A'), 0]);
    }

    #[test]
    fn registry_helpers_report_every_failure_and_trim_to_the_stored_string() {
        let dummy = ptr::null_mut();
        let mut closed = 0;
        assert!(!write_run_key_with(
            &[1],
            &[2],
            &[3],
            |_, _| 5,
            unused_run_key_set,
            unused_run_key_close,
        ));
        assert_eq!(closed, 0);
        assert_eq!(unused_run_key_set(dummy, &[], &[]), 9);
        assert!(!write_run_key_with(
            &[1],
            &[2],
            &[3],
            |_, key| {
                *key = dummy;
                0
            },
            |key, _, _| {
                assert_eq!(key, dummy);
                9
            },
            |key| {
                assert_eq!(key, dummy);
                closed += 1;
            },
        ));
        assert!(write_run_key_with(
            &[1],
            &[2],
            &[3],
            |_, key| {
                *key = dummy;
                0
            },
            |_, _, _| 0,
            |_| closed += 1,
        ));
        assert_eq!(closed, 2);

        assert_eq!(
            read_run_key_with(
                &[1],
                &[2],
                |_, _| 5,
                unused_run_key_query,
                unused_run_key_close,
            ),
            None
        );
        let mut ignored_value = [0u16; 1];
        let mut ignored_bytes = 0;
        let mut ignored_kind = 0;
        assert_eq!(
            unused_run_key_query(
                dummy,
                &[2],
                &mut ignored_value,
                &mut ignored_bytes,
                &mut ignored_kind,
            ),
            9
        );
        unused_run_key_close(dummy);
        assert_eq!(
            read_run_key_with(
                &[1],
                &[2],
                |_, key| {
                    *key = dummy;
                    0
                },
                |_, _, _, _, kind| {
                    *kind = REG_SZ;
                    5
                },
                |_| {},
            ),
            None
        );
        assert_eq!(
            read_run_key_with(
                &[1],
                &[2],
                |_, key| {
                    *key = dummy;
                    0
                },
                |_, _, value, bytes, kind| {
                    value[..2].copy_from_slice(&[u16::from(b'h'), 0]);
                    *bytes = 4;
                    *kind = REG_DWORD;
                    0
                },
                |_| {},
            ),
            None
        );
        assert_eq!(
            read_run_key_with(
                &[1],
                &[2],
                |_, key| {
                    *key = dummy;
                    0
                },
                |_, _, value, bytes, kind| {
                    value[..3].copy_from_slice(&[u16::from(b'h'), u16::from(b'i'), 0]);
                    *bytes = 6;
                    *kind = REG_SZ;
                    0
                },
                |_| {},
            ),
            Some("hi".to_owned())
        );
        assert_eq!(
            read_run_key_with(
                &[1],
                &[2],
                |_, key| {
                    *key = dummy;
                    0
                },
                |_, _, value, bytes, kind| {
                    value.fill(u16::from(b'x'));
                    *bytes = u32::MAX;
                    *kind = REG_SZ;
                    0
                },
                |_| {},
            )
            .map(|value| value.len()),
            Some(1024)
        );

        let deleted = Cell::new(0);
        remove_run_key_with(
            &[1],
            &[2],
            |_, _| 5,
            unused_run_key_delete,
            unused_run_key_close,
        );
        unused_run_key_delete(dummy, &[2]);
        remove_run_key_with(
            &[1],
            &[2],
            |_, key| {
                *key = dummy;
                0
            },
            |_, _| deleted.set(deleted.get() + 1),
            |_| {},
        );
        assert_eq!(deleted.get(), 1);
    }

    #[test]
    fn run_key_adapter_round_trips_its_real_value() {
        let entry = unique("deskhopplus-helper-unit");
        let executable = std::env::current_exe()
            .expect("the test process has an executable")
            .to_string_lossy()
            .into_owned();
        remove_run_key(&entry);
        assert!(write_run_key(&entry, &executable));
        assert_eq!(read_run_key(&entry), Some(command_line(&executable)));
        remove_run_key(&entry);
        assert_eq!(read_run_key(&entry), None);
    }

    #[test]
    fn startup_path_fails_cleanly_and_real_shell_links_round_trip() {
        assert_eq!(
            startup_link_path_with(|folder| {
                *folder = ptr::null_mut();
                S_OK
            }),
            None
        );
        assert_eq!(startup_link_path_with(|_| -1), None);
        assert!(
            startup_link_path()
                .expect("Windows has a Startup known folder")
                .ends_with(format!("{ENTRY_NAME}.lnk"))
        );
        let _ = create_shell_link();

        let target = |_: &Path| Some("helper.exe".to_owned());
        assert!(!startup_folder_matches(None, "helper.exe", target));
        assert_eq!(target(Path::new("ignored")).as_deref(), Some("helper.exe"));
        assert!(startup_folder_matches(
            Some(PathBuf::from("startup.lnk")),
            "helper.exe",
            |_| Some("HELPER.EXE".to_owned())
        ));
        assert!(!startup_folder_matches(
            Some(PathBuf::from("startup.lnk")),
            "helper.exe",
            |_| None
        ));
        assert!(!startup_folder_matches(
            Some(PathBuf::from("startup.lnk")),
            "helper.exe",
            |_| Some("other.exe".to_owned())
        ));

        remove_startup_link(None);
        let removable = std::env::temp_dir().join(format!("{}.lnk", unique("deskhop-remove")));
        std::fs::write(&removable, b"link").expect("the temporary link is written");
        remove_startup_link(Some(removable.clone()));
        assert!(!removable.exists());
    }

    #[test]
    fn shell_link_helper_checks_each_set_and_persist_step() {
        let link = Path::new("result.lnk");

        assert!(!write_startup_link_with(
            None,
            link,
            "helper.exe",
            (|_, _| true, |_, _| true, |_, _| true),
            no_persist_file,
            |_, _| S_OK,
        ));
        assert!(no_persist_file(&dummy_com()).is_none());
        for failure_stage in 0..3 {
            let stage = Cell::new(0);
            assert!(!write_startup_link_with(
                Some(dummy_com()),
                link,
                "helper.exe",
                (
                    |_, _| {
                        stage.set(stage.get() + 1);
                        failure_stage != 0
                    },
                    |_, _| {
                        stage.set(stage.get() + 1);
                        failure_stage != 1
                    },
                    |_, _| {
                        stage.set(stage.get() + 1);
                        failure_stage != 2
                    },
                ),
                no_persist_file,
                |_, _| S_OK,
            ));
            assert_eq!(stage.get(), failure_stage + 1);
        }
        assert!(!write_startup_link_with(
            Some(dummy_com()),
            link,
            "helper.exe",
            (|_, _| true, |_, _| true, |_, _| true),
            |_| None,
            |_, _| S_OK,
        ));
        assert!(!write_startup_link_with(
            Some(dummy_com()),
            link,
            "helper.exe",
            (|_, _| true, |_, _| true, |_, _| true),
            dummy_query,
            |_, _| -1,
        ));
        assert!(write_startup_link_with(
            Some(dummy_com()),
            link,
            "helper.exe",
            (|_, _| true, |_, _| true, |_, _| true),
            dummy_query,
            |_, _| S_OK,
        ));

        assert_eq!(
            link_target_with(None, link, |_| None, |_, _| S_OK, |_, _| S_OK,),
            None
        );
        assert_eq!(
            link_target_with(Some(dummy_com()), link, |_| None, |_, _| S_OK, |_, _| S_OK,),
            None
        );
        assert_eq!(
            link_target_with(Some(dummy_com()), link, dummy_query, |_, _| -1, |_, _| S_OK,),
            None
        );
        assert_eq!(
            link_target_with(Some(dummy_com()), link, dummy_query, |_, _| S_OK, |_, _| -1,),
            None
        );
        let target = link_target_with(
            Some(dummy_com()),
            link,
            dummy_query,
            |_, _| S_OK,
            |_, out| {
                unsafe {
                    out.write(u16::from(b'A'));
                    out.add(1).write(u16::from(b'B'));
                    out.add(2).write(0);
                }
                S_OK
            },
        );
        assert_eq!(target.as_deref(), Some("AB"));
        assert_eq!(
            link_target_with(
                Some(dummy_com()),
                link,
                dummy_query,
                |_, _| S_OK,
                |_, out| {
                    unsafe {
                        std::slice::from_raw_parts_mut(out, 32_768).fill(u16::from(b'Z'));
                    }
                    S_OK
                },
            )
            .map(|value| value.len()),
            Some(32_768)
        );

        let vtable = fake_vtable();
        let mut object = fake_com(&vtable);
        let pointer = (&mut *object as *mut FakeCom).cast::<c_void>();
        object.query_pointer.set(pointer);
        let shell = ComPointer { pointer };
        assert!(shell.query(&GUID::from_u128(0)).is_none());
        object.query_status.set(S_OK);
        assert!(shell.query(&GUID::from_u128(0)).is_some());

        object.set_status.set(-1);
        assert!(!write_startup_link_from(
            Some(ComPointer { pointer }),
            link,
            "helper.exe"
        ));
        object.set_status.set(S_OK);
        assert!(write_startup_link_from(
            Some(ComPointer { pointer }),
            link,
            "helper.exe"
        ));
        assert_eq!(object.set_calls.get(), 4);
        assert_eq!(object.persist_calls.get(), 1);

        object.path_status.set(S_OK);
        assert_eq!(
            link_target_from(Some(ComPointer { pointer }), link).as_deref(),
            Some("X")
        );
        assert_eq!(object.persist_calls.get(), 2);
        assert_eq!(object.path_calls.get(), 1);
        assert!(object.releases.get() > 0);
    }

    #[test]
    fn real_com_helpers_expose_failure_and_success_results() {
        assert!(com_pointer_from_result(-1, ptr::null_mut()).is_none());
        assert!(com_pointer_from_result(S_OK, ptr::null_mut()).is_none());
        let vtable = fake_vtable();
        let mut object = fake_com(&vtable);
        let pointer = (&mut *object as *mut FakeCom).cast::<c_void>();
        object.query_pointer.set(pointer);
        object.query_status.set(S_OK);
        let shell = ComPointer { pointer };
        let file = shell
            .query(&IID_IPERSIST_FILE)
            .expect("the fake shell link implements IPersistFile");
        assert!(call_shell_link_set_path(&shell, ptr::null()));
        assert!(call_shell_link_set_arguments(&shell, ptr::null()));
        assert!(call_shell_link_set_description(&shell, ptr::null()));
        assert_eq!(
            unsafe { call_persist_file_load(&file, ptr::null(), 0) },
            S_OK
        );
        assert_eq!(
            unsafe { call_persist_file_save(&file, ptr::null(), 1) },
            S_OK
        );
        let mut path = vec![0u16; 32_768];
        assert_eq!(
            call_shell_link_get_path(&shell, path.as_mut_ptr(), path.len() as i32),
            S_OK
        );
        assert_eq!(path[0], u16::from(b'X'));
    }

    #[test]
    fn platform_drives_every_ladder_rung_and_none_without_panicking() {
        let mut default = WinAutostartPlatform::default();
        assert_eq!(default.entry_name, ENTRY_NAME);
        assert!(!default.current_exe().is_empty());
        let _ = default.launched_by_autostart();
        assert!(!default.write(Mechanism::None, "helper.exe"));
        assert!(!default.reads_back(Mechanism::None, "helper.exe"));
        default.remove(Mechanism::None);
        assert!(!default.write(Mechanism::LogonTask, ""));

        let entry = unique("deskhopplus-ladder");
        let executable = std::env::current_exe()
            .expect("the test process has an executable")
            .to_string_lossy()
            .into_owned();
        let mut platform = WinAutostartPlatform::with_entry_name(entry);

        platform.remove(Mechanism::LogonTask);
        let _ = platform.write(Mechanism::LogonTask, &executable);
        let _ = platform.reads_back(Mechanism::LogonTask, &executable);
        platform.remove(Mechanism::LogonTask);

        platform.remove(Mechanism::RunKey);
        assert!(platform.write(Mechanism::RunKey, &executable));
        assert!(platform.reads_back(Mechanism::RunKey, &executable));
        platform.remove(Mechanism::RunKey);

        platform.remove(Mechanism::StartupFolder);
        let _ = platform.write(Mechanism::StartupFolder, &executable);
        let _ = platform.reads_back(Mechanism::StartupFolder, &executable);
        platform.remove(Mechanism::StartupFolder);
    }
}
