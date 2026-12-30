// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

//! Production Windows entry point, hidden window, and message loop.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::{OsString, c_void};
use std::iter;
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Devices::HumanInterfaceDevice::GUID_DEVINTERFACE_HID;
use windows_sys::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HANDLE, HMODULE, HWND, LPARAM, S_OK, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows_sys::Win32::System::Power::{
    HPOWERNOTIFY, POWERBROADCAST_SETTING, RegisterPowerSettingNotification,
    RegisterSuspendResumeNotification, UnregisterPowerSettingNotification,
    UnregisterSuspendResumeNotification,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
};
use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, DBT_DEVTYP_DEVICEINTERFACE,
    DEV_BROADCAST_DEVICEINTERFACE_W, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DestroyWindow,
    DispatchMessageW, HDEVNOTIFY, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
    PeekMessageW, PostMessageW, PostQuitMessage, QS_ALLINPUT, RegisterClassW,
    RegisterDeviceNotificationW, RegisterWindowMessageW, SW_SHOWNORMAL, SetTimer, TranslateMessage,
    UnregisterDeviceNotification, WM_APP, WM_CLIPBOARDUPDATE, WM_CLOSE, WM_DESTROY,
    WM_DEVICECHANGE, WM_ENDSESSION, WM_POWERBROADCAST, WM_QUIT, WM_TIMER, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows_sys::core::{PCWSTR, PWSTR, w};

use crate::autostart::{Autostart, AutostartPlatform};
use crate::autostart_ladder::Mechanism;
use crate::clip::ClipService;
use crate::clipboard_host::ClipboardHost;
use crate::config_api::{ApiRequest, config_api_answer, config_api_refusal};
use crate::config_http::{CONFIG_PAGE, ConfigHttp, Reply};
use crate::config_service::Answer;
use crate::cursor::CursorPlacement;
use crate::debug_logging::DebugLog;
use crate::file_store::FileStore;
use crate::fw_push::Phase;
use crate::fw_update::read_firmware_file;
use crate::hid_transport::HidTransport;
use crate::runtime::{HelperRuntime, RuntimeParts, RuntimePlatform};
use crate::secret_store::{
    HardwareIdentityProvider, IdentityBackend, IdentityManager, LoadedIdentity, Protection,
    RandomSource, SecretStore,
};
use crate::session::HelperSession;
use crate::single_instance::{Acquire, SingleInstance};
use crate::tray_model::{PresenceEvent, TrayCommand, TrayModel, TrayView};
use crate::windows_adapters::{
    BcryptRandom, CLIPBOARD_READ_DONE_MESSAGE, CngAeadProvider, DpapiProtection, NamedMutexLock,
    WinClipboard, WinHidBackend, WindowsCursorPlatform,
};
use crate::windows_autostart::WinAutostartPlatform;
use crate::windows_identity::TpmIdentityProvider;
use crate::windows_tray::{
    GdiplusSession, MENU_READ_TIMER_ID, TRAY_CALLBACK_MESSAGE, TRAY_PROMOTE_TIMER_ID, WinTray,
};

const WINDOW_CLASS: PCWSTR = w!("deskhopplus_helper");
const BEAT_TIMER_ID: usize = 1;
const CONFIG_JOBS_MESSAGE: u32 = WM_APP + 3;
const CONFIG_PORT: u16 = 47_821;
const CONFIG_IDLE_MS: u64 = 120_000;
const TICK_MS: u32 = 250;
const TICK_SLACK_MS: u32 = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ShutdownAction {
    RemoveClipboardListener,
    UnregisterNotifications,
    DetachTray,
    DestroyWindow,
    StopTransport,
    StopConfigHttp,
    UninitializeCom,
}

const SHUTDOWN_ACTIONS: [ShutdownAction; 7] = [
    ShutdownAction::RemoveClipboardListener,
    ShutdownAction::UnregisterNotifications,
    ShutdownAction::DetachTray,
    ShutdownAction::DestroyWindow,
    ShutdownAction::StopTransport,
    ShutdownAction::StopConfigHttp,
    ShutdownAction::UninitializeCom,
];

static APP_POINTER: AtomicPtr<WindowsApp> = AtomicPtr::new(ptr::null_mut());

struct ConfigJob {
    request: ApiRequest,
    reply: Reply,
}

struct WindowsPlatform {
    secrets: Box<dyn HelperSecrets>,
    tray: Rc<RefCell<TrayModel>>,
    log: Arc<Mutex<DebugLog>>,
}

struct NotificationHandles {
    device: HDEVNOTIFY,
    suspend: HPOWERNOTIFY,
    display: HPOWERNOTIFY,
}

trait HelperSecrets {
    fn load_identity(&mut self) -> Result<LoadedIdentity, String>;
    fn load_board_key(&mut self) -> Vec<u8>;
    fn save_board_key(&mut self, key: &[u8]) -> bool;
}

impl<P, R> HelperSecrets for SecretStore<P, R>
where
    P: Protection,
    R: RandomSource,
{
    fn load_identity(&mut self) -> Result<LoadedIdentity, String> {
        let identity = SecretStore::load_identity(self)?;
        let persisted = identity.persisted;
        Ok(LoadedIdentity {
            session: identity.into_session_identity(),
            backend: IdentityBackend::Dpapi,
            persisted,
            fallback_reason: None,
        })
    }

    fn load_board_key(&mut self) -> Vec<u8> {
        SecretStore::load_board_key(self)
    }

    fn save_board_key(&mut self, key: &[u8]) -> bool {
        SecretStore::save_board_key(self, key)
    }
}

impl<P, R, H> HelperSecrets for IdentityManager<P, R, H>
where
    P: Protection,
    R: RandomSource,
    H: HardwareIdentityProvider,
{
    fn load_identity(&mut self) -> Result<LoadedIdentity, String> {
        IdentityManager::load_identity(self)
    }

    fn load_board_key(&mut self) -> Vec<u8> {
        IdentityManager::load_board_key(self)
    }

    fn save_board_key(&mut self, key: &[u8]) -> bool {
        IdentityManager::save_board_key(self, key)
    }
}

trait WindowsStartup {
    fn instance_lock(&mut self) -> Box<dyn crate::single_instance::InstanceLock>;
    fn initialize_com(&mut self) -> bool;
    fn application_directory(&mut self) -> PathBuf;
    fn create_window(&mut self) -> Result<HWND, String>;
    fn taskbar_created(&mut self) -> u32;
    fn start_gdiplus(&mut self) -> Option<GdiplusSession>;
    fn register_notifications(&mut self, window: HWND) -> NotificationHandles;
    fn secrets(&mut self, directory: &Path) -> Box<dyn HelperSecrets>;
    fn aead(&mut self) -> Option<CngAeadProvider>;
    fn clipboard(&mut self, window: HWND, log: Arc<Mutex<DebugLog>>) -> WinClipboard;
    fn register_clipboard_listener(&mut self, window: HWND) -> bool;
    fn file_store(&mut self, log: Arc<Mutex<DebugLog>>) -> FileStore;
    fn autostart(&mut self, directory: &Path, log: Arc<Mutex<DebugLog>>) -> Box<dyn AppAutostart>;
    fn tray(&mut self) -> Box<dyn AppTray>;
    fn windows_api(&mut self) -> Arc<dyn AppWindowsApi>;
    fn choose_firmware(&mut self) -> Box<dyn FnMut(HWND) -> Option<PathBuf>>;
    fn now_ms(&mut self) -> u32;
}

struct SystemWindowsStartup {
    file_root: PathBuf,
    firmware_dialog: Rc<dyn FirmwareDialogApi>,
}

impl Default for SystemWindowsStartup {
    fn default() -> Self {
        Self {
            file_root: FileStore::default_root(),
            firmware_dialog: Rc::new(SystemFirmwareDialogApi),
        }
    }
}

trait AppRuntime {
    fn start(&mut self);
    fn hid_wait_handles(&self) -> Vec<usize>;
    fn pump_hid(&mut self);
    fn tick(&mut self, now: u32);
    fn tick_in_nested_loop(&mut self, now: u32);
    fn session_can_send_bulk(&self) -> bool;
    fn rescan_hid(&mut self);
    fn poll_clipboard(&mut self);
    fn power_event(&mut self, event: u32);
    fn begin_config_request(&mut self, request: &ApiRequest) -> Result<u32, String>;
    fn take_config_answers(&mut self) -> Vec<(u32, Answer)>;
    fn firmware_phase(&self) -> Phase;
    fn start_firmware_update(&mut self, bytes: &[u8]) -> Result<(), String>;
    fn accept_files(&mut self, id: u32);
    fn decline_files(&mut self, id: u32);
    fn abort_receive(&mut self);
    fn abort_send(&mut self);
    fn stop_transport(&mut self);
    fn shutdown(&mut self);
}

trait AppTray {
    fn attach(&mut self, window: HWND);
    fn detach(&mut self);
    fn sync(&mut self, view: &TrayView, events: &[PresenceEvent]);
    fn on_timer(&mut self);
    fn on_callback(
        &mut self,
        parameter: LPARAM,
        autostart_enabled: bool,
        debug_logging_enabled: bool,
    ) -> Option<TrayCommand>;
    fn take_messages(&mut self) -> Vec<String>;
}

trait AppConfigHttp {
    fn start(&mut self) -> bool;
    fn port(&self) -> u16;
    fn idle_for(&self, milliseconds: u64) -> bool;
    fn close_asked(&self) -> bool;
    fn stop(&mut self);
}

trait AppAutostart {
    fn start(&mut self);
    fn enabled(&self) -> bool;
    fn enable(&mut self);
    fn disable(&mut self);
}

trait AppWindowsApi: Send + Sync {
    fn set_timer(&self, window: HWND, timer: usize, interval: u32);
    fn wait(&self, handles: &[HANDLE], timeout: u32, wake_mask: u32, wake_flags: u32) -> u32;
    fn peek_message(&self, message: &mut MSG) -> bool;
    fn translate_message(&self, message: &MSG);
    fn dispatch_message(&self, message: &MSG);
    fn def_window_proc(&self, window: HWND, message: u32, parameter: usize, detail: isize)
    -> isize;
    fn post_quit(&self, code: i32);
    fn post_message(&self, window: HWND, message: u32) -> bool;
    fn shell_execute(&self, window: HWND, target: &[u16]) -> isize;
    fn remove_clipboard_listener(&self, window: HWND);
    fn unregister_device_notification(&self, notification: HDEVNOTIFY);
    fn unregister_suspend_notification(&self, notification: HPOWERNOTIFY);
    fn unregister_power_notification(&self, notification: HPOWERNOTIFY);
    fn destroy_window(&self, window: HWND);
    fn uninitialize_com(&self);
}

struct SystemWindowsAppApi;

impl RuntimePlatform for WindowsPlatform {
    fn store_board_key(&mut self, key: &[u8]) -> bool {
        self.secrets.save_board_key(key)
    }

    fn show_state(&mut self, state: u8) {
        self.tray.borrow_mut().show_state(state);
    }

    fn ask_about_files(&mut self, offer: &crate::clip::FileOffer) {
        self.tray.borrow_mut().ask_about_files(offer);
    }

    fn withdraw_file_question(&mut self, id: u32) {
        self.tray.borrow_mut().withdraw_file_question(id);
    }

    fn tell_user(&mut self, message: &str) {
        self.tray.borrow_mut().tell_user(message);
    }

    fn tell_news(&mut self, message: &str) {
        self.tray.borrow_mut().tell_news(message);
    }

    fn show_peer(&mut self, connected: bool) {
        self.tray.borrow_mut().show_peer(connected);
    }

    fn show_progress(&mut self, received: u64, total: u64) {
        self.tray.borrow_mut().show_progress(received, total);
    }

    fn show_sending(&mut self, sending: bool) {
        self.tray.borrow_mut().show_sending(sending);
    }

    fn show_firmware(&mut self, sent: u32, total: u32) {
        self.tray.borrow_mut().show_firmware(sent, total);
    }

    fn note_firmware(&mut self, message: &str, warning: bool) {
        self.tray.borrow_mut().note_firmware(message, warning);
    }

    fn log(&mut self, message: &str) {
        write_log(&self.log, message);
    }
}

struct LoggedAutostartPlatform {
    inner: WinAutostartPlatform,
    log: Arc<Mutex<DebugLog>>,
}

impl AutostartPlatform for LoggedAutostartPlatform {
    fn current_exe(&mut self) -> String {
        self.inner.current_exe()
    }

    fn launched_by_autostart(&mut self) -> bool {
        self.inner.launched_by_autostart()
    }

    fn write(&mut self, mechanism: Mechanism, exe: &str) -> bool {
        self.inner.write(mechanism, exe)
    }

    fn reads_back(&mut self, mechanism: Mechanism, exe: &str) -> bool {
        self.inner.reads_back(mechanism, exe)
    }

    fn remove(&mut self, mechanism: Mechanism) {
        self.inner.remove(mechanism);
    }

    fn log(&mut self, message: &str) {
        write_log(&self.log, message);
    }
}

impl AppRuntime for HelperRuntime<WinClipboard, WindowsPlatform> {
    fn start(&mut self) {
        HelperRuntime::start(self);
    }

    fn hid_wait_handles(&self) -> Vec<usize> {
        HelperRuntime::hid_wait_handles(self)
    }

    fn pump_hid(&mut self) {
        HelperRuntime::pump_hid(self);
    }

    fn tick(&mut self, now: u32) {
        HelperRuntime::tick(self, now);
    }

    fn tick_in_nested_loop(&mut self, now: u32) {
        HelperRuntime::tick_in_nested_loop(self, now);
    }

    fn session_can_send_bulk(&self) -> bool {
        self.session().can_send_bulk()
    }

    fn rescan_hid(&mut self) {
        HelperRuntime::rescan_hid(self);
    }

    fn poll_clipboard(&mut self) {
        HelperRuntime::poll_clipboard(self);
    }

    fn power_event(&mut self, event: u32) {
        HelperRuntime::power_event(self, event);
    }

    fn begin_config_request(&mut self, request: &ApiRequest) -> Result<u32, String> {
        HelperRuntime::begin_config_request(self, request)
    }

    fn take_config_answers(&mut self) -> Vec<(u32, Answer)> {
        HelperRuntime::take_config_answers(self)
    }

    fn firmware_phase(&self) -> Phase {
        self.firmware_update().phase()
    }

    fn start_firmware_update(&mut self, bytes: &[u8]) -> Result<(), String> {
        HelperRuntime::start_firmware_update(self, bytes)
    }

    fn accept_files(&mut self, id: u32) {
        HelperRuntime::accept_files(self, id);
    }

    fn decline_files(&mut self, id: u32) {
        HelperRuntime::decline_files(self, id);
    }

    fn abort_receive(&mut self) {
        HelperRuntime::abort_receive(self);
    }

    fn abort_send(&mut self) {
        HelperRuntime::abort_send(self);
    }

    fn stop_transport(&mut self) {
        HelperRuntime::transport_mut(self).stop();
    }

    fn shutdown(&mut self) {
        self.clipboard_mut().shutdown();
    }
}

impl AppTray for WinTray {
    fn attach(&mut self, window: HWND) {
        WinTray::attach(self, window);
    }

    fn detach(&mut self) {
        WinTray::detach(self);
    }

    fn sync(&mut self, view: &TrayView, events: &[PresenceEvent]) {
        WinTray::sync(self, view, events);
    }

    fn on_timer(&mut self) {
        WinTray::on_timer(self);
    }

    fn on_callback(
        &mut self,
        parameter: LPARAM,
        autostart_enabled: bool,
        debug_logging_enabled: bool,
    ) -> Option<TrayCommand> {
        WinTray::on_callback(self, parameter, autostart_enabled, debug_logging_enabled)
    }

    fn take_messages(&mut self) -> Vec<String> {
        WinTray::take_messages(self)
    }
}

impl AppConfigHttp for ConfigHttp {
    fn start(&mut self) -> bool {
        ConfigHttp::start(self)
    }

    fn port(&self) -> u16 {
        ConfigHttp::port(self)
    }

    fn idle_for(&self, milliseconds: u64) -> bool {
        ConfigHttp::idle_for(self, milliseconds)
    }

    fn close_asked(&self) -> bool {
        ConfigHttp::close_asked(self)
    }

    fn stop(&mut self) {
        ConfigHttp::stop(self);
    }
}

impl<P: AutostartPlatform> AppAutostart for Autostart<P> {
    fn start(&mut self) {
        Autostart::start(self);
    }

    fn enabled(&self) -> bool {
        self.record().enabled
    }

    fn enable(&mut self) {
        Autostart::enable(self);
    }

    fn disable(&mut self) {
        Autostart::disable(self);
    }
}

impl AppWindowsApi for SystemWindowsAppApi {
    fn set_timer(&self, window: HWND, timer: usize, interval: u32) {
        unsafe {
            SetTimer(window, timer, interval, None);
        }
    }

    fn wait(&self, handles: &[HANDLE], timeout: u32, wake_mask: u32, wake_flags: u32) -> u32 {
        unsafe {
            MsgWaitForMultipleObjectsEx(
                handles.len() as u32,
                if handles.is_empty() {
                    ptr::null()
                } else {
                    handles.as_ptr()
                },
                timeout,
                wake_mask,
                wake_flags,
            )
        }
    }

    fn peek_message(&self, message: &mut MSG) -> bool {
        unsafe { PeekMessageW(message, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 }
    }

    fn translate_message(&self, message: &MSG) {
        unsafe {
            TranslateMessage(message);
        }
    }

    fn dispatch_message(&self, message: &MSG) {
        unsafe {
            DispatchMessageW(message);
        }
    }

    fn def_window_proc(
        &self,
        window: HWND,
        message: u32,
        parameter: usize,
        detail: isize,
    ) -> isize {
        unsafe { DefWindowProcW(window, message, parameter, detail) }
    }

    fn post_quit(&self, code: i32) {
        unsafe {
            PostQuitMessage(code);
        }
    }

    fn post_message(&self, window: HWND, message: u32) -> bool {
        unsafe { PostMessageW(window, message, 0, 0) != 0 }
    }

    fn shell_execute(&self, window: HWND, target: &[u16]) -> isize {
        (unsafe {
            ShellExecuteW(
                window,
                w!("open"),
                target.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        }) as isize
    }

    fn remove_clipboard_listener(&self, window: HWND) {
        unsafe {
            windows_sys::Win32::System::DataExchange::RemoveClipboardFormatListener(window);
        }
    }

    fn unregister_device_notification(&self, notification: HDEVNOTIFY) {
        unsafe {
            UnregisterDeviceNotification(notification);
        }
    }

    fn unregister_suspend_notification(&self, notification: HPOWERNOTIFY) {
        unsafe {
            UnregisterSuspendResumeNotification(notification);
        }
    }

    fn unregister_power_notification(&self, notification: HPOWERNOTIFY) {
        unsafe {
            UnregisterPowerSettingNotification(notification);
        }
    }

    fn destroy_window(&self, window: HWND) {
        unsafe {
            DestroyWindow(window);
        }
    }

    fn uninitialize_com(&self) {
        unsafe {
            OleUninitialize();
        }
    }
}

impl WindowsStartup for SystemWindowsStartup {
    fn instance_lock(&mut self) -> Box<dyn crate::single_instance::InstanceLock> {
        Box::new(NamedMutexLock::default())
    }

    fn initialize_com(&mut self) -> bool {
        unsafe { OleInitialize(ptr::null()) >= 0 }
    }

    fn application_directory(&mut self) -> PathBuf {
        application_directory()
    }

    fn create_window(&mut self) -> Result<HWND, String> {
        create_window()
    }

    fn taskbar_created(&mut self) -> u32 {
        unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
    }

    fn start_gdiplus(&mut self) -> Option<GdiplusSession> {
        GdiplusSession::start()
    }

    fn register_notifications(&mut self, window: HWND) -> NotificationHandles {
        let mut filter = DEV_BROADCAST_DEVICEINTERFACE_W {
            dbcc_size: std::mem::size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
            dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE,
            dbcc_classguid: GUID_DEVINTERFACE_HID,
            ..DEV_BROADCAST_DEVICEINTERFACE_W::default()
        };
        NotificationHandles {
            device: unsafe {
                RegisterDeviceNotificationW(
                    window,
                    (&mut filter as *mut DEV_BROADCAST_DEVICEINTERFACE_W).cast(),
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                )
            },
            suspend: unsafe {
                RegisterSuspendResumeNotification(window, DEVICE_NOTIFY_WINDOW_HANDLE)
            },
            display: unsafe {
                RegisterPowerSettingNotification(
                    window,
                    &GUID_CONSOLE_DISPLAY_STATE,
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                )
            },
        }
    }

    fn secrets(&mut self, directory: &Path) -> Box<dyn HelperSecrets> {
        Box::new(IdentityManager::new(
            directory,
            DpapiProtection,
            BcryptRandom,
            TpmIdentityProvider::new(),
        ))
    }

    fn aead(&mut self) -> Option<CngAeadProvider> {
        CngAeadProvider::new()
    }

    fn clipboard(&mut self, window: HWND, log: Arc<Mutex<DebugLog>>) -> WinClipboard {
        WinClipboard::new_with_log(window, log_callback(log))
    }

    fn register_clipboard_listener(&mut self, window: HWND) -> bool {
        unsafe { windows_sys::Win32::System::DataExchange::AddClipboardFormatListener(window) != 0 }
    }

    fn file_store(&mut self, log: Arc<Mutex<DebugLog>>) -> FileStore {
        FileStore::with_log(self.file_root.clone(), log_callback(log))
    }

    fn autostart(&mut self, directory: &Path, log: Arc<Mutex<DebugLog>>) -> Box<dyn AppAutostart> {
        Box::new(Autostart::new(
            directory,
            LoggedAutostartPlatform {
                inner: WinAutostartPlatform::default(),
                log,
            },
        ))
    }

    fn tray(&mut self) -> Box<dyn AppTray> {
        Box::new(WinTray::default())
    }

    fn windows_api(&mut self) -> Arc<dyn AppWindowsApi> {
        Arc::new(SystemWindowsAppApi)
    }

    fn choose_firmware(&mut self) -> Box<dyn FnMut(HWND) -> Option<PathBuf>> {
        let dialog = Rc::clone(&self.firmware_dialog);
        Box::new(move |window| choose_firmware_with(window, dialog.as_ref()))
    }

    fn now_ms(&mut self) -> u32 {
        now_ms()
    }
}

pub struct WindowsApp {
    window: HWND,
    taskbar_created: u32,
    tray: Box<dyn AppTray>,
    _gdiplus: Option<GdiplusSession>,
    tray_model: Rc<RefCell<TrayModel>>,
    runtime: Box<dyn AppRuntime>,
    config_http: Option<Box<dyn AppConfigHttp>>,
    config_jobs: Arc<Mutex<VecDeque<ConfigJob>>>,
    config_replies: HashMap<u32, Reply>,
    config_connected: Arc<AtomicBool>,
    autostart: Box<dyn AppAutostart>,
    _single_instance: SingleInstance,
    log: Arc<Mutex<DebugLog>>,
    os: Arc<dyn AppWindowsApi>,
    choose_firmware: Box<dyn FnMut(HWND) -> Option<PathBuf>>,
    device_notification: HDEVNOTIFY,
    suspend_notification: HPOWERNOTIFY,
    display_notification: HPOWERNOTIFY,
    clipboard_listener: bool,
    com_initialized: bool,
    last_tick: u32,
    in_beat: bool,
    dispatching: u32,
    shutting_down: bool,
}

pub fn run() -> i32 {
    run_with_app(WindowsApp::new_with_startup(
        &mut SystemWindowsStartup::default(),
    ))
}

fn fill_required(random: &mut impl RandomSource, bytes: &mut [u8], on_failure: fn() -> !) {
    if !random.fill(bytes) {
        on_failure();
    }
}

fn production_entropy() -> impl FnMut(&mut [u8]) {
    let mut random = BcryptRandom;
    move |bytes| fill_required(&mut random, bytes, std::process::abort)
}

fn run_with_app(app: Result<Box<WindowsApp>, String>) -> i32 {
    let Ok(mut app) = app else {
        return 1;
    };
    APP_POINTER.store(&mut *app as *mut WindowsApp, Ordering::Release);
    app.start();
    let result = app.run_loop();
    APP_POINTER.store(ptr::null_mut(), Ordering::Release);
    app.shutdown();
    result
}

impl WindowsApp {
    fn new_with_startup(startup: &mut impl WindowsStartup) -> Result<Box<Self>, String> {
        let mut single_instance = SingleInstance::new(startup.instance_lock());
        match single_instance.acquire() {
            Acquire::Acquired => {}
            Acquire::AlreadyRunning => return Err("another helper is already running".to_owned()),
            Acquire::Failed(detail) => return Err(detail),
        }

        let com_initialized = startup.initialize_com();

        let directory = startup.application_directory();
        std::fs::create_dir_all(&directory)
            .map_err(|error| format!("could not create {}: {error}", directory.display()))?;
        let enabled = crate::debug_logging::is_on(&directory);
        let debug = DebugLog::start(&directory, enabled);
        let log = Arc::new(Mutex::new(debug));

        let window = startup.create_window()?;
        let taskbar_created = startup.taskbar_created();
        let gdiplus = startup.start_gdiplus();
        if gdiplus.is_none() {
            write_log(
                &log,
                "the image codec could not start; images and percent icons will not be drawn",
            );
        }

        let NotificationHandles {
            device: device_notification,
            suspend: suspend_notification,
            display: display_notification,
        } = startup.register_notifications(window);
        if device_notification.is_null() {
            write_log(
                &log,
                &format!(
                    "could not register for device notifications (error {})",
                    unsafe { GetLastError() }
                ),
            );
        }
        if suspend_notification == 0 {
            write_log(
                &log,
                &format!(
                    "could not register for sleep notifications (error {})",
                    unsafe { GetLastError() }
                ),
            );
        }
        if display_notification == 0 {
            write_log(
                &log,
                &format!(
                    "could not register for screen on/off notifications (error {})",
                    unsafe { GetLastError() }
                ),
            );
        }

        let mut secrets = startup.secrets(&directory);
        let loaded = match secrets.load_identity() {
            Ok(identity) => identity,
            Err(error) => {
                write_log(
                    &log,
                    &format!("could not load or create this helper's key: {error}"),
                );
                return Err("could not load or create this helper's key".to_owned());
            }
        };
        let LoadedIdentity {
            session: session_identity,
            backend,
            persisted,
            fallback_reason,
        } = loaded;
        write_log(
            &log,
            &format!("helper key id: {}", hex(&session_identity.key_id)),
        );
        match backend {
            IdentityBackend::Tpm => write_log(&log, "helper identity: TPM-backed CNG key"),
            IdentityBackend::Dpapi => match fallback_reason {
                Some(reason) => {
                    write_log(&log, &format!("helper identity: DPAPI fallback ({reason})"))
                }
                None => write_log(&log, "helper identity: DPAPI-protected key"),
            },
        }
        if !persisted {
            write_log(
                &log,
                "this key could not be written and exists only in memory; pairing will work now and be gone after a restart, because the next start draws a different key",
            );
        }
        let board_key = secrets.load_board_key();
        write_log(
            &log,
            if board_key.is_empty() {
                "no stored board key: this helper must pair before it has a session"
            } else {
                "stored board key found: this helper has paired with a board before"
            },
        );
        let board_key = <[u8; 64]>::try_from(board_key.as_slice()).ok();
        let session = HelperSession::new(session_identity, board_key, production_entropy());

        let clipboard_service = match startup.aead() {
            Some(aead) => ClipService::new(
                Box::new(aead),
                production_entropy(),
                ClipService::DEFAULT_CAPACITY,
            ),
            None => {
                write_log(
                    &log,
                    "this machine has no AES-GCM provider; the clipboard cannot be sealed and so will not be carried",
                );
                ClipService::without_aead(production_entropy(), ClipService::DEFAULT_CAPACITY)
            }
        };
        let cursor = CursorPlacement::new(Box::new(WindowsCursorPlatform::default()));

        let clipboard = startup.clipboard(window, Arc::clone(&log));
        let clipboard_host = ClipboardHost::new(clipboard);
        let clipboard_listener = startup.register_clipboard_listener(window);
        if !clipboard_listener {
            write_log(
                &log,
                "the clipboard listener could not be registered; copies made on this computer will not be sent",
            );
        }

        let tray_model = Rc::new(RefCell::new(TrayModel::default()));
        let platform = WindowsPlatform {
            secrets,
            tray: Rc::clone(&tray_model),
            log: Arc::clone(&log),
        };
        let transport = HidTransport::new(Box::new(WinHidBackend::default()));

        let mut files = startup.file_store(Arc::clone(&log));
        files.collect_garbage();

        let now = startup.now_ms();
        let runtime = HelperRuntime::new_with_file_store(
            RuntimeParts {
                session,
                transport,
                clipboard_service,
                cursor,
                clipboard: clipboard_host,
                platform,
                now_ms: now,
            },
            files,
        );

        let mut autostart = startup.autostart(&directory, Arc::clone(&log));
        autostart.start();

        Ok(Box::new(Self {
            window,
            taskbar_created,
            tray: startup.tray(),
            _gdiplus: gdiplus,
            tray_model,
            runtime: Box::new(runtime),
            config_http: None,
            config_jobs: Arc::new(Mutex::new(VecDeque::new())),
            config_replies: HashMap::new(),
            config_connected: Arc::new(AtomicBool::new(false)),
            autostart,
            _single_instance: single_instance,
            log,
            os: startup.windows_api(),
            choose_firmware: startup.choose_firmware(),
            device_notification,
            suspend_notification,
            display_notification,
            clipboard_listener,
            com_initialized,
            last_tick: now,
            in_beat: false,
            dispatching: 0,
            shutting_down: false,
        }))
    }

    fn start(&mut self) {
        self.tray.attach(self.window);
        self.sync_tray();
        self.os.set_timer(self.window, BEAT_TIMER_ID, TICK_MS);
        write_log(&self.log, "deskhop helper started; waiting for the channel");
        self.runtime.start();
        self.sync_tray();
    }

    fn run_loop(&mut self) -> i32 {
        loop {
            let handles = self
                .runtime
                .hid_wait_handles()
                .into_iter()
                .take(64)
                .map(|handle| handle as HANDLE)
                .collect::<Vec<_>>();
            let count = handles.len() as u32;
            let result = self
                .os
                .wait(&handles, TICK_MS, QS_ALLINPUT, MWMO_INPUTAVAILABLE);

            let mut exit = None;
            if result == WAIT_OBJECT_0 + count {
                loop {
                    let mut message = MSG::default();
                    if !self.os.peek_message(&mut message) {
                        break;
                    }
                    if message.message == WM_QUIT {
                        exit = Some(message.wParam as i32);
                        break;
                    }
                    self.os.translate_message(&message);
                    self.dispatching = message.message;
                    self.os.dispatch_message(&message);
                    self.dispatching = 0;
                }
            }
            if let Some(exit) = exit {
                return exit;
            }

            self.runtime.pump_hid();
            self.beat(now_ms(), false);
        }
    }

    fn beat(&mut self, now: u32, nested: bool) {
        if self.in_beat {
            return;
        }
        self.in_beat = true;
        self.runtime.pump_hid();
        if now.wrapping_sub(self.last_tick) >= TICK_MS - TICK_SLACK_MS {
            self.last_tick = now;
            if nested {
                self.runtime.tick_in_nested_loop(now);
            } else {
                self.runtime.tick(now);
            }
            self.config_connected
                .store(self.runtime.session_can_send_bulk(), Ordering::Release);
            if let Some(http) = self.config_http.as_ref()
                && (http.close_asked() || http.idle_for(CONFIG_IDLE_MS))
            {
                self.config_http
                    .take()
                    .expect("the config page was present before stopping")
                    .stop();
                write_log(
                    &self.log,
                    "config page: stopped; the tray menu opens it again",
                );
            }
        }
        self.drain_config_answers();
        self.sync_tray();
        self.in_beat = false;
    }

    fn handle_message(
        &mut self,
        window: HWND,
        message: u32,
        parameter: usize,
        detail: isize,
    ) -> isize {
        if message == self.taskbar_created && self.taskbar_created != 0 {
            self.tray.detach();
            self.tray.attach(self.window);
            self.sync_tray();
            return 0;
        }

        match message {
            CONFIG_JOBS_MESSAGE => {
                self.drain_config_jobs();
                0
            }
            WM_TIMER => {
                if parameter == BEAT_TIMER_ID || parameter == MENU_READ_TIMER_ID {
                    self.beat(now_ms(), self.dispatching != WM_TIMER);
                } else if parameter == TRAY_PROMOTE_TIMER_ID {
                    self.tray.on_timer();
                    self.flush_tray_log();
                }
                0
            }
            WM_DEVICECHANGE => {
                if matches!(
                    parameter as u32,
                    DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE
                ) {
                    self.runtime.rescan_hid();
                    self.sync_tray();
                }
                1
            }
            WM_CLIPBOARDUPDATE | CLIPBOARD_READ_DONE_MESSAGE => {
                self.runtime.poll_clipboard();
                self.sync_tray();
                0
            }
            WM_POWERBROADCAST => {
                self.handle_power(parameter as u32, detail);
                self.sync_tray();
                1
            }
            TRAY_CALLBACK_MESSAGE => {
                if let Some(command) = self.tray.on_callback(
                    detail as LPARAM,
                    self.autostart.enabled(),
                    self.log.lock().map(|log| log.enabled()).unwrap_or(false),
                ) {
                    self.execute_command(command);
                }
                self.sync_tray();
                0
            }
            WM_CLOSE | WM_ENDSESSION => {
                self.os.post_quit(0);
                0
            }
            WM_DESTROY => {
                if window == self.window {
                    self.window = ptr::null_mut();
                }
                self.os.post_quit(0);
                0
            }
            _ => self.os.def_window_proc(window, message, parameter, detail),
        }
    }

    fn handle_power(&mut self, event: u32, detail: isize) {
        match event {
            0x4 => write_log(&self.log, "Windows is going to sleep (PBT_APMSUSPEND)"),
            0x12 => write_log(&self.log, "Windows woke up (PBT_APMRESUMEAUTOMATIC)"),
            0x7 => write_log(
                &self.log,
                "Windows woke up for the user (PBT_APMRESUMESUSPEND)",
            ),
            0x8013 if detail != 0 => {
                let setting = detail as *const POWERBROADCAST_SETTING;
                if unsafe { (*setting).DataLength } == 4 {
                    let state = unsafe { *(*setting).Data.as_ptr().cast::<u32>() };
                    let word = match state {
                        0 => "off",
                        1 => "on",
                        2 => "dimmed",
                        _ => "state ?",
                    };
                    write_log(
                        &self.log,
                        &format!("screen {word} (GUID_CONSOLE_DISPLAY_STATE {state})"),
                    );
                }
            }
            _ => {}
        }
        self.runtime.power_event(event);
    }

    fn drain_config_jobs(&mut self) {
        loop {
            let job = self
                .config_jobs
                .lock()
                .ok()
                .and_then(|mut jobs| jobs.pop_front());
            let Some(ConfigJob { request, reply }) = job else {
                break;
            };
            match self.runtime.begin_config_request(&request) {
                Ok(cookie) => {
                    self.config_replies.insert(cookie, reply);
                }
                Err(detail) => reply.send(config_api_refusal(&detail)),
            }
        }
        self.drain_config_answers();
    }

    fn drain_config_answers(&mut self) {
        let answers = self.runtime.take_config_answers();
        for (cookie, answer) in answers {
            if let Some(reply) = self.config_replies.remove(&cookie) {
                reply.send(config_api_answer(answer.status, &answer.value));
            }
        }
    }

    fn start_config_page(&mut self) {
        if self
            .config_http
            .as_ref()
            .is_some_and(|http| http.port() != 0)
        {
            return;
        }
        if let Some(mut stale) = self.config_http.take() {
            stale.stop();
        }
        let jobs = Arc::clone(&self.config_jobs);
        let connected = Arc::clone(&self.config_connected);
        let log = Arc::clone(&self.log);
        let window = self.window as usize;
        let os = Arc::clone(&self.os);
        let http = ConfigHttp::new(
            CONFIG_PAGE,
            CONFIG_PORT,
            move || connected.load(Ordering::Acquire),
            move |message| write_log(&log, message),
            move |request, reply| {
                submit_config_request(&jobs, os.as_ref(), window as HWND, request, reply);
            },
        );
        self.install_config_http(http);
    }

    fn install_config_http<H: AppConfigHttp + 'static>(&mut self, mut http: H) {
        if !http.start() {
            write_log(
                &self.log,
                "config page: not started; the drive's page is unaffected",
            );
            return;
        }
        self.config_http = Some(Box::new(http));
    }

    fn open_config_page(&mut self) {
        self.start_config_page();
        self.open_started_config_page();
    }

    fn open_started_config_page(&mut self) {
        let Some(port) = self
            .config_http
            .as_ref()
            .map(|http| http.port())
            .filter(|port| *port != 0)
        else {
            return;
        };
        let url = wide(&format!("http://127.0.0.1:{port}/"));
        let opened = self.os.shell_execute(self.window, &url);
        if opened <= 32 {
            write_log(
                &self.log,
                &format!("could not open the config page in a browser; it is at 127.0.0.1:{port}"),
            );
        }
    }

    fn start_firmware_update(&mut self) {
        if !matches!(self.runtime.firmware_phase(), Phase::Idle | Phase::Failed) {
            write_log(&self.log, "firmware: a push is already running");
            return;
        }
        let Some(path) = (self.choose_firmware)(self.window) else {
            write_log(&self.log, "firmware: no file chosen");
            return;
        };
        let bytes = match read_firmware_file(&path) {
            Ok(bytes) => bytes,
            Err(detail) => {
                self.firmware_failed(&detail);
                return;
            }
        };
        if let Err(detail) = self.runtime.start_firmware_update(&bytes) {
            self.firmware_failed(&detail);
            return;
        }
        self.sync_tray();
    }

    fn firmware_failed(&mut self, detail: &str) {
        write_log(&self.log, &format!("firmware: {detail}"));
        self.tray_model
            .borrow_mut()
            .note_firmware(&format!("Firmware update failed: {detail}"), true);
        self.sync_tray();
    }

    fn execute_command(&mut self, command: TrayCommand) {
        match command {
            TrayCommand::AcceptFiles => {
                if let Some(offer) = self.tray_model.borrow_mut().take_question() {
                    self.runtime.accept_files(offer.id);
                }
            }
            TrayCommand::DeclineFiles => {
                if let Some(offer) = self.tray_model.borrow_mut().take_question() {
                    self.runtime.decline_files(offer.id);
                }
            }
            TrayCommand::AbortReceive => self.runtime.abort_receive(),
            TrayCommand::AbortSend => self.runtime.abort_send(),
            TrayCommand::Autostart => {
                if self.autostart.enabled() {
                    self.autostart.disable();
                } else {
                    self.autostart.enable();
                }
            }
            TrayCommand::DebugLogging => self.toggle_debug_logging(),
            TrayCommand::ConfigPage => self.open_config_page(),
            TrayCommand::UpdateFirmware => self.start_firmware_update(),
            TrayCommand::Quit => self.os.post_quit(0),
        }
    }

    fn toggle_debug_logging(&mut self) {
        let Ok(mut log) = self.log.lock() else {
            return;
        };
        let enabled = !log.enabled();
        let saved = log.set(enabled);
        drop(log);
        if !saved {
            write_log(
                &self.log,
                "could not save the Debug logging choice; it lasts until the helper quits",
            );
        }
        if enabled {
            write_log(&self.log, "debug logging enabled");
        }
    }

    fn sync_tray(&mut self) {
        self.drain_config_answers();
        let (view, events) = {
            let mut model = self.tray_model.borrow_mut();
            (model.view(), model.take_events())
        };
        self.tray.sync(&view, &events);
        self.flush_tray_log();
    }

    fn flush_tray_log(&mut self) {
        for message in self.tray.take_messages() {
            write_log(&self.log, &message);
        }
    }

    fn shutdown(&mut self) {
        if self.shutting_down {
            return;
        }
        self.shutting_down = true;
        let window = self.window;
        for action in SHUTDOWN_ACTIONS {
            match action {
                ShutdownAction::RemoveClipboardListener => {
                    if self.clipboard_listener && !window.is_null() {
                        self.os.remove_clipboard_listener(window);
                        self.clipboard_listener = false;
                    }
                }
                ShutdownAction::UnregisterNotifications => {
                    if !self.device_notification.is_null() {
                        self.os
                            .unregister_device_notification(self.device_notification);
                        self.device_notification = ptr::null_mut();
                    }
                    if self.suspend_notification != 0 {
                        self.os
                            .unregister_suspend_notification(self.suspend_notification);
                        self.suspend_notification = 0;
                    }
                    if self.display_notification != 0 {
                        self.os
                            .unregister_power_notification(self.display_notification);
                        self.display_notification = 0;
                    }
                }
                ShutdownAction::DetachTray => self.tray.detach(),
                ShutdownAction::DestroyWindow => {
                    if !window.is_null() {
                        self.os.destroy_window(window);
                        self.window = ptr::null_mut();
                    }
                }
                ShutdownAction::StopTransport => self.runtime.stop_transport(),
                ShutdownAction::StopConfigHttp => {
                    if let Some(mut http) = self.config_http.take() {
                        http.stop();
                    }
                }
                ShutdownAction::UninitializeCom => {
                    self.runtime.shutdown();
                    if self.com_initialized {
                        self.os.uninitialize_com();
                        self.com_initialized = false;
                    }
                }
            }
        }
    }
}

fn enqueue_while_unpoisoned<T>(queue: &Mutex<VecDeque<T>>, item: T) -> bool {
    queue
        .lock()
        .map(|mut queue| {
            queue.push_back(item);
        })
        .is_ok()
}

fn submit_config_request(
    jobs: &Mutex<VecDeque<ConfigJob>>,
    os: &dyn AppWindowsApi,
    window: HWND,
    request: ApiRequest,
    reply: Reply,
) {
    if !enqueue_while_unpoisoned(
        jobs,
        ConfigJob {
            request,
            reply: reply.clone(),
        },
    ) {
        reply.send(config_api_refusal(
            "the config request queue is unavailable",
        ));
        return;
    }
    let _ = os.post_message(window, CONFIG_JOBS_MESSAGE);
}

impl Drop for WindowsApp {
    fn drop(&mut self) {
        self.shutdown();
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    parameter: usize,
    detail: isize,
) -> isize {
    let app = APP_POINTER.load(Ordering::Acquire);
    let app = if app.is_null() {
        None
    } else {
        Some(unsafe { &mut *app })
    };
    dispatch_window_message(app, window, message, parameter, detail)
}

fn dispatch_window_message(
    app: Option<&mut WindowsApp>,
    window: HWND,
    message: u32,
    parameter: usize,
    detail: isize,
) -> isize {
    let Some(app) = app else {
        return SystemWindowsAppApi.def_window_proc(window, message, parameter, detail);
    };
    if app.window != window {
        return SystemWindowsAppApi.def_window_proc(window, message, parameter, detail);
    }
    app.handle_message(window, message, parameter, detail)
}

trait WindowSystemApi {
    fn module_handle(&self) -> HMODULE;
    fn register_class(&self, class: &WNDCLASSW) -> u32;
    fn last_error(&self) -> u32;
    fn create_window(&self, module: HMODULE) -> HWND;
}

struct SystemWindowApi;

impl WindowSystemApi for SystemWindowApi {
    fn module_handle(&self) -> HMODULE {
        unsafe { GetModuleHandleW(ptr::null()) }
    }

    fn register_class(&self, class: &WNDCLASSW) -> u32 {
        u32::from(unsafe { RegisterClassW(class) })
    }

    fn last_error(&self) -> u32 {
        unsafe { GetLastError() }
    }

    fn create_window(&self, module: HMODULE) -> HWND {
        unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                WINDOW_CLASS,
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                module,
                ptr::null(),
            )
        }
    }
}

fn create_window() -> Result<HWND, String> {
    create_window_with(&SystemWindowApi)
}

fn create_window_with(api: &impl WindowSystemApi) -> Result<HWND, String> {
    let module = api.module_handle();
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: module,
        lpszClassName: WINDOW_CLASS,
        ..WNDCLASSW::default()
    };
    if api.register_class(&class) == 0 {
        let error = api.last_error();
        if error != ERROR_CLASS_ALREADY_EXISTS {
            return Err(format!("RegisterClassW failed with Win32 error {error}"));
        }
    }
    let window = api.create_window(module);
    if window.is_null() {
        return Err(format!(
            "CreateWindowExW failed with Win32 error {}",
            api.last_error()
        ));
    }
    Ok(window)
}

trait KnownFolderApi {
    fn local_app_data(&self, folder: &mut PWSTR) -> i32;
    fn free(&self, pointer: *mut c_void);
    fn environment_value(&self) -> Option<OsString>;
    fn temp_directory(&self) -> PathBuf;
}

struct SystemKnownFolderApi;

impl KnownFolderApi for SystemKnownFolderApi {
    fn local_app_data(&self, folder: &mut PWSTR) -> i32 {
        unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, ptr::null_mut(), folder) }
    }

    fn free(&self, pointer: *mut c_void) {
        unsafe {
            CoTaskMemFree(pointer);
        }
    }

    fn environment_value(&self) -> Option<OsString> {
        std::env::var_os("LOCALAPPDATA")
    }

    fn temp_directory(&self) -> PathBuf {
        std::env::temp_dir()
    }
}

fn application_directory() -> PathBuf {
    application_directory_with(&SystemKnownFolderApi)
}

fn application_directory_with(api: &impl KnownFolderApi) -> PathBuf {
    let mut folder: PWSTR = ptr::null_mut();
    let status = api.local_app_data(&mut folder);
    if status == S_OK && !folder.is_null() {
        let mut length = 0usize;
        while unsafe { *folder.add(length) } != 0 {
            length += 1;
        }
        let path = PathBuf::from(String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(folder, length)
        }))
        .join("deskhopplus");
        api.free(folder.cast());
        return path;
    }
    api.environment_value()
        .map(PathBuf::from)
        .unwrap_or_else(|| api.temp_directory())
        .join("deskhopplus")
}

trait FirmwareDialogApi {
    fn choose(&self, dialog: &mut OPENFILENAMEW) -> bool;
}

struct SystemFirmwareDialogApi;

impl FirmwareDialogApi for SystemFirmwareDialogApi {
    fn choose(&self, dialog: &mut OPENFILENAMEW) -> bool {
        unsafe { GetOpenFileNameW(dialog) != 0 }
    }
}

fn choose_firmware_with(window: HWND, api: &dyn FirmwareDialogApi) -> Option<PathBuf> {
    let mut path = [0u16; 260];
    let filter: Vec<u16> = "Firmware image (*.uf2)\0*.uf2\0All files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: window,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrTitle: w!("Choose the firmware image to send"),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY,
        ..OPENFILENAMEW::default()
    };
    if !api.choose(&mut dialog) {
        return None;
    }
    let length = path.iter().position(|character| *character == 0)?;
    Some(PathBuf::from(String::from_utf16_lossy(&path[..length])))
}

fn now_ms() -> u32 {
    unsafe { GetTickCount64() as u32 }
}

fn write_log(log: &Arc<Mutex<DebugLog>>, message: &str) {
    if let Ok(mut log) = log.lock() {
        log.write(now_ms(), message);
    }
}

fn log_callback(log: Arc<Mutex<DebugLog>>) -> impl FnMut(&str) {
    move |message| write_log(&log, message)
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut text, "{byte:02x}");
    }
    text
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::{FileEntry, FileOffer};
    use crate::session::Identity as SessionIdentity;
    use crate::single_instance::InstanceLock;

    static APP_POINTER_TEST_LOCK: Mutex<()> = Mutex::new(());
    static CONFIG_PAGE_TEST_LOCK: Mutex<()> = Mutex::new(());

    struct RefusingRandom;

    impl RandomSource for RefusingRandom {
        fn fill(&mut self, _output: &mut [u8]) -> bool {
            false
        }
    }

    #[derive(Default)]
    struct FakeRuntimeState {
        calls: Vec<String>,
        handles: Vec<usize>,
        session_bulk: bool,
        config_results: VecDeque<Result<u32, String>>,
        config_answers: VecDeque<(u32, Answer)>,
        firmware_phase: Phase,
        firmware_result: Option<Result<(), String>>,
        firmware_bytes: Vec<u8>,
    }

    struct FakeRuntime {
        state: Rc<RefCell<FakeRuntimeState>>,
    }

    impl AppRuntime for FakeRuntime {
        fn start(&mut self) {
            self.state.borrow_mut().calls.push("start".to_owned());
        }

        fn hid_wait_handles(&self) -> Vec<usize> {
            self.state.borrow().handles.clone()
        }

        fn pump_hid(&mut self) {
            self.state.borrow_mut().calls.push("pump".to_owned());
        }

        fn tick(&mut self, now: u32) {
            self.state.borrow_mut().calls.push(format!("tick:{now}"));
        }

        fn tick_in_nested_loop(&mut self, now: u32) {
            self.state.borrow_mut().calls.push(format!("nested:{now}"));
        }

        fn session_can_send_bulk(&self) -> bool {
            self.state.borrow().session_bulk
        }

        fn rescan_hid(&mut self) {
            self.state.borrow_mut().calls.push("rescan".to_owned());
        }

        fn poll_clipboard(&mut self) {
            self.state.borrow_mut().calls.push("clipboard".to_owned());
        }

        fn power_event(&mut self, event: u32) {
            self.state.borrow_mut().calls.push(format!("power:{event}"));
        }

        fn begin_config_request(&mut self, request: &ApiRequest) -> Result<u32, String> {
            self.state.borrow_mut().calls.push(format!(
                "config:{}:{}:{}",
                request.method, request.target, request.body
            ));
            self.state
                .borrow_mut()
                .config_results
                .pop_front()
                .unwrap_or_else(|| Err("no synthetic config result".to_owned()))
        }

        fn take_config_answers(&mut self) -> Vec<(u32, Answer)> {
            self.state.borrow_mut().config_answers.drain(..).collect()
        }

        fn firmware_phase(&self) -> Phase {
            self.state.borrow().firmware_phase
        }

        fn start_firmware_update(&mut self, bytes: &[u8]) -> Result<(), String> {
            let mut state = self.state.borrow_mut();
            state.calls.push("firmware".to_owned());
            state.firmware_bytes = bytes.to_vec();
            state.firmware_result.take().unwrap_or(Ok(()))
        }

        fn accept_files(&mut self, id: u32) {
            self.state.borrow_mut().calls.push(format!("accept:{id}"));
        }

        fn decline_files(&mut self, id: u32) {
            self.state.borrow_mut().calls.push(format!("decline:{id}"));
        }

        fn abort_receive(&mut self) {
            self.state
                .borrow_mut()
                .calls
                .push("abort-receive".to_owned());
        }

        fn abort_send(&mut self) {
            self.state.borrow_mut().calls.push("abort-send".to_owned());
        }

        fn stop_transport(&mut self) {
            self.state.borrow_mut().calls.push("stop".to_owned());
        }

        fn shutdown(&mut self) {
            self.state.borrow_mut().calls.push("shutdown".to_owned());
        }
    }

    #[derive(Default)]
    struct FakeTrayState {
        calls: Vec<String>,
        syncs: Vec<(TrayView, Vec<PresenceEvent>)>,
        callback: Option<TrayCommand>,
        messages: VecDeque<String>,
    }

    struct FakeTray {
        state: Rc<RefCell<FakeTrayState>>,
    }

    impl AppTray for FakeTray {
        fn attach(&mut self, window: HWND) {
            self.state
                .borrow_mut()
                .calls
                .push(format!("attach:{}", window as usize));
        }

        fn detach(&mut self) {
            self.state.borrow_mut().calls.push("detach".to_owned());
        }

        fn sync(&mut self, view: &TrayView, events: &[PresenceEvent]) {
            self.state
                .borrow_mut()
                .syncs
                .push((view.clone(), events.to_vec()));
        }

        fn on_timer(&mut self) {
            self.state.borrow_mut().calls.push("timer".to_owned());
        }

        fn on_callback(
            &mut self,
            parameter: LPARAM,
            autostart_enabled: bool,
            debug_logging_enabled: bool,
        ) -> Option<TrayCommand> {
            let mut state = self.state.borrow_mut();
            state.calls.push(format!(
                "callback:{parameter}:{autostart_enabled}:{debug_logging_enabled}"
            ));
            state.callback.take()
        }

        fn take_messages(&mut self) -> Vec<String> {
            self.state.borrow_mut().messages.drain(..).collect()
        }
    }

    struct FakeConfigHttpState {
        start_result: bool,
        starts: usize,
        port: u16,
        idle: bool,
        close: bool,
        idle_queries: Vec<u64>,
        stops: usize,
    }

    impl Default for FakeConfigHttpState {
        fn default() -> Self {
            Self {
                start_result: true,
                starts: 0,
                port: 45_000,
                idle: false,
                close: false,
                idle_queries: Vec::new(),
                stops: 0,
            }
        }
    }

    struct FakeConfigHttp {
        state: Rc<RefCell<FakeConfigHttpState>>,
    }

    impl AppConfigHttp for FakeConfigHttp {
        fn start(&mut self) -> bool {
            let mut state = self.state.borrow_mut();
            state.starts += 1;
            state.start_result
        }

        fn port(&self) -> u16 {
            self.state.borrow().port
        }

        fn idle_for(&self, milliseconds: u64) -> bool {
            let mut state = self.state.borrow_mut();
            state.idle_queries.push(milliseconds);
            state.idle
        }

        fn close_asked(&self) -> bool {
            self.state.borrow().close
        }

        fn stop(&mut self) {
            self.state.borrow_mut().stops += 1;
        }
    }

    #[derive(Default)]
    struct FakeAutostartState {
        enabled: bool,
        calls: Vec<&'static str>,
    }

    struct FakeAutostart {
        state: Rc<RefCell<FakeAutostartState>>,
    }

    impl AppAutostart for FakeAutostart {
        fn start(&mut self) {
            self.state.borrow_mut().calls.push("start");
        }

        fn enabled(&self) -> bool {
            self.state.borrow().enabled
        }

        fn enable(&mut self) {
            let mut state = self.state.borrow_mut();
            state.enabled = true;
            state.calls.push("enable");
        }

        fn disable(&mut self) {
            let mut state = self.state.borrow_mut();
            state.enabled = false;
            state.calls.push("disable");
        }
    }

    #[derive(Clone, Copy)]
    struct FakeMessage {
        message: u32,
        w_param: usize,
    }

    struct FakeWindowsState {
        calls: Vec<String>,
        wait_results: VecDeque<u32>,
        messages_on_wait: VecDeque<Vec<FakeMessage>>,
        messages: VecDeque<FakeMessage>,
        post_message_result: bool,
        shell_result: isize,
        default_result: isize,
    }

    impl Default for FakeWindowsState {
        fn default() -> Self {
            Self {
                calls: Vec::new(),
                wait_results: VecDeque::new(),
                messages_on_wait: VecDeque::new(),
                messages: VecDeque::new(),
                post_message_result: true,
                shell_result: 42,
                default_result: -17,
            }
        }
    }

    #[derive(Clone)]
    struct FakeWindowsApi {
        state: Arc<Mutex<FakeWindowsState>>,
    }

    impl AppWindowsApi for FakeWindowsApi {
        fn set_timer(&self, window: HWND, timer: usize, interval: u32) {
            self.state
                .lock()
                .unwrap()
                .calls
                .push(format!("timer:{}:{timer}:{interval}", window as usize));
        }

        fn wait(&self, handles: &[HANDLE], timeout: u32, wake_mask: u32, wake_flags: u32) -> u32 {
            let mut state = self.state.lock().unwrap();
            state.calls.push(format!(
                "wait:{}:{timeout}:{wake_mask}:{wake_flags}",
                handles.len()
            ));
            let result = state.wait_results.pop_front().unwrap_or(WAIT_OBJECT_0);
            if let Some(messages) = state.messages_on_wait.pop_front() {
                state.messages.extend(messages);
            }
            result
        }

        fn peek_message(&self, message: &mut MSG) -> bool {
            let mut state = self.state.lock().unwrap();
            let Some(queued) = state.messages.pop_front() else {
                state.calls.push("peek:empty".to_owned());
                return false;
            };
            state.calls.push(format!("peek:{}", queued.message));
            *message = MSG {
                message: queued.message,
                wParam: queued.w_param,
                ..MSG::default()
            };
            true
        }

        fn translate_message(&self, message: &MSG) {
            self.state
                .lock()
                .unwrap()
                .calls
                .push(format!("translate:{}", message.message));
        }

        fn dispatch_message(&self, message: &MSG) {
            self.state
                .lock()
                .unwrap()
                .calls
                .push(format!("dispatch:{}", message.message));
        }

        fn def_window_proc(
            &self,
            window: HWND,
            message: u32,
            parameter: usize,
            detail: isize,
        ) -> isize {
            self.state.lock().unwrap().calls.push(format!(
                "default:{}:{message}:{parameter}:{detail}",
                window as usize
            ));
            self.state.lock().unwrap().default_result
        }

        fn post_quit(&self, code: i32) {
            self.state
                .lock()
                .unwrap()
                .calls
                .push(format!("quit:{code}"));
        }

        fn post_message(&self, window: HWND, message: u32) -> bool {
            let mut state = self.state.lock().unwrap();
            state
                .calls
                .push(format!("post:{}:{message}", window as usize));
            state.post_message_result
        }

        fn shell_execute(&self, window: HWND, target: &[u16]) -> isize {
            let length = target
                .iter()
                .position(|character| *character == 0)
                .unwrap_or(target.len());
            let target = String::from_utf16_lossy(&target[..length]);
            let mut state = self.state.lock().unwrap();
            state
                .calls
                .push(format!("shell:{}:{target}", window as usize));
            state.shell_result
        }

        fn remove_clipboard_listener(&self, window: HWND) {
            self.state
                .lock()
                .unwrap()
                .calls
                .push(format!("clipboard-listener:{}", window as usize));
        }

        fn unregister_device_notification(&self, notification: HDEVNOTIFY) {
            self.state
                .lock()
                .unwrap()
                .calls
                .push(format!("device-notification:{}", notification as usize));
        }

        fn unregister_suspend_notification(&self, notification: HPOWERNOTIFY) {
            self.state
                .lock()
                .unwrap()
                .calls
                .push(format!("suspend-notification:{notification}"));
        }

        fn unregister_power_notification(&self, notification: HPOWERNOTIFY) {
            self.state
                .lock()
                .unwrap()
                .calls
                .push(format!("power-notification:{notification}"));
        }

        fn destroy_window(&self, window: HWND) {
            self.state
                .lock()
                .unwrap()
                .calls
                .push(format!("destroy:{}", window as usize));
        }

        fn uninitialize_com(&self) {
            self.state
                .lock()
                .unwrap()
                .calls
                .push("uninitialize-com".to_owned());
        }
    }

    struct FakeInstanceLock;

    impl InstanceLock for FakeInstanceLock {
        fn try_acquire(&mut self, _name: &str) -> Result<bool, String> {
            Ok(true)
        }

        fn release(&mut self) {}
    }

    struct ScriptedInstanceLock {
        result: Result<bool, String>,
    }

    impl InstanceLock for ScriptedInstanceLock {
        fn try_acquire(&mut self, _name: &str) -> Result<bool, String> {
            self.result.clone()
        }

        fn release(&mut self) {}
    }

    #[derive(Default)]
    struct FakeSecretsState {
        identity: Option<Result<LoadedIdentity, String>>,
        board_key: Option<Vec<u8>>,
        save_result: bool,
        saved: Vec<Vec<u8>>,
    }

    struct FakeSecrets {
        state: Rc<RefCell<FakeSecretsState>>,
    }

    impl HelperSecrets for FakeSecrets {
        fn load_identity(&mut self) -> Result<LoadedIdentity, String> {
            self.state
                .borrow_mut()
                .identity
                .take()
                .expect("the scripted identity is available once")
        }

        fn load_board_key(&mut self) -> Vec<u8> {
            self.state.borrow_mut().board_key.take().unwrap_or_default()
        }

        fn save_board_key(&mut self, key: &[u8]) -> bool {
            self.state.borrow_mut().saved.push(key.to_vec());
            self.state.borrow().save_result
        }
    }

    fn scripted_identity(
        persisted: bool,
        backend: IdentityBackend,
        fallback_reason: Option<&str>,
    ) -> LoadedIdentity {
        let mut private_key = [0u8; 32];
        private_key[31] = 1;
        LoadedIdentity {
            session: SessionIdentity::from_private_key([2; 64], [3; 8], private_key),
            backend,
            persisted,
            fallback_reason: fallback_reason.map(str::to_owned),
        }
    }

    struct ScriptedStartup {
        calls: Rc<RefCell<Vec<&'static str>>>,
        instance_result: Result<bool, String>,
        com_initialized: bool,
        directory: PathBuf,
        file_root: PathBuf,
        window_result: Result<HWND, String>,
        taskbar: u32,
        gdiplus: bool,
        device_notification: HDEVNOTIFY,
        suspend_notification: HPOWERNOTIFY,
        display_notification: HPOWERNOTIFY,
        secrets: Rc<RefCell<FakeSecretsState>>,
        aead: bool,
        clipboard_listener: bool,
        autostart: Rc<RefCell<FakeAutostartState>>,
        tray: Rc<RefCell<FakeTrayState>>,
        os: Arc<Mutex<FakeWindowsState>>,
        now: u32,
    }

    impl ScriptedStartup {
        fn new(directory: PathBuf) -> Self {
            Self {
                calls: Rc::new(RefCell::new(Vec::new())),
                instance_result: Ok(true),
                com_initialized: true,
                file_root: directory.join("files"),
                directory,
                window_result: Ok(0x1000usize as HWND),
                taskbar: 0x2000,
                gdiplus: true,
                device_notification: 0x3000usize as HDEVNOTIFY,
                suspend_notification: 0x4000,
                display_notification: 0x5000,
                secrets: Rc::new(RefCell::new(FakeSecretsState {
                    identity: Some(Ok(scripted_identity(false, IdentityBackend::Tpm, None))),
                    board_key: Some(vec![7; 64]),
                    save_result: true,
                    ..FakeSecretsState::default()
                })),
                aead: true,
                clipboard_listener: true,
                autostart: Rc::new(RefCell::new(FakeAutostartState::default())),
                tray: Rc::new(RefCell::new(FakeTrayState::default())),
                os: Arc::new(Mutex::new(FakeWindowsState::default())),
                now: 0x1234,
            }
        }

        fn record(&self, call: &'static str) {
            self.calls.borrow_mut().push(call);
        }
    }

    impl WindowsStartup for ScriptedStartup {
        fn instance_lock(&mut self) -> Box<dyn InstanceLock> {
            self.record("instance");
            Box::new(ScriptedInstanceLock {
                result: self.instance_result.clone(),
            })
        }

        fn initialize_com(&mut self) -> bool {
            self.record("com");
            self.com_initialized
        }

        fn application_directory(&mut self) -> PathBuf {
            self.record("directory");
            self.directory.clone()
        }

        fn create_window(&mut self) -> Result<HWND, String> {
            self.record("window");
            self.window_result.clone()
        }

        fn taskbar_created(&mut self) -> u32 {
            self.record("taskbar");
            self.taskbar
        }

        fn start_gdiplus(&mut self) -> Option<GdiplusSession> {
            self.record("gdiplus");
            self.gdiplus.then(GdiplusSession::for_test)
        }

        fn register_notifications(&mut self, _window: HWND) -> NotificationHandles {
            self.record("notifications");
            NotificationHandles {
                device: self.device_notification,
                suspend: self.suspend_notification,
                display: self.display_notification,
            }
        }

        fn secrets(&mut self, _directory: &Path) -> Box<dyn HelperSecrets> {
            self.record("secrets");
            Box::new(FakeSecrets {
                state: Rc::clone(&self.secrets),
            })
        }

        fn aead(&mut self) -> Option<CngAeadProvider> {
            self.record("aead");
            self.aead
                .then(|| CngAeadProvider::new().expect("Windows CI provides the AES-GCM provider"))
        }

        fn clipboard(&mut self, window: HWND, log: Arc<Mutex<DebugLog>>) -> WinClipboard {
            self.record("clipboard");
            WinClipboard::new_with_log(window, move |message| write_log(&log, message))
        }

        fn register_clipboard_listener(&mut self, _window: HWND) -> bool {
            self.record("listener");
            self.clipboard_listener
        }

        fn file_store(&mut self, log: Arc<Mutex<DebugLog>>) -> FileStore {
            self.record("files");
            FileStore::with_log(self.file_root.clone(), move |message| {
                write_log(&log, message);
            })
        }

        fn autostart(
            &mut self,
            _directory: &Path,
            _log: Arc<Mutex<DebugLog>>,
        ) -> Box<dyn AppAutostart> {
            self.record("autostart");
            Box::new(FakeAutostart {
                state: Rc::clone(&self.autostart),
            })
        }

        fn tray(&mut self) -> Box<dyn AppTray> {
            self.record("tray");
            Box::new(FakeTray {
                state: Rc::clone(&self.tray),
            })
        }

        fn windows_api(&mut self) -> Arc<dyn AppWindowsApi> {
            self.record("os");
            Arc::new(FakeWindowsApi {
                state: Arc::clone(&self.os),
            })
        }

        fn choose_firmware(&mut self) -> Box<dyn FnMut(HWND) -> Option<PathBuf>> {
            self.record("firmware-picker");
            Box::new(|_| None)
        }

        fn now_ms(&mut self) -> u32 {
            self.record("now");
            self.now
        }
    }

    struct FakeWindowApi {
        module: HMODULE,
        registration: u32,
        error: u32,
        window: HWND,
    }

    impl WindowSystemApi for FakeWindowApi {
        fn module_handle(&self) -> HMODULE {
            self.module
        }

        fn register_class(&self, _class: &WNDCLASSW) -> u32 {
            self.registration
        }

        fn last_error(&self) -> u32 {
            self.error
        }

        fn create_window(&self, _module: HMODULE) -> HWND {
            self.window
        }
    }

    struct FakeKnownFolderApi<'a> {
        status: i32,
        folder: *mut u16,
        environment: Option<OsString>,
        temp: &'a Path,
        freed: std::cell::Cell<bool>,
    }

    impl KnownFolderApi for FakeKnownFolderApi<'_> {
        fn local_app_data(&self, folder: &mut PWSTR) -> i32 {
            *folder = self.folder;
            self.status
        }

        fn free(&self, _pointer: *mut c_void) {
            self.freed.set(true);
        }

        fn environment_value(&self) -> Option<OsString> {
            self.environment.clone()
        }

        fn temp_directory(&self) -> PathBuf {
            self.temp.to_path_buf()
        }
    }

    enum FakeFirmwareDialogApi {
        Cancel,
        Select(Vec<u16>),
        Fill,
    }

    impl FirmwareDialogApi for FakeFirmwareDialogApi {
        fn choose(&self, dialog: &mut OPENFILENAMEW) -> bool {
            unsafe {
                match self {
                    Self::Cancel => return false,
                    Self::Select(path) => {
                        std::ptr::copy_nonoverlapping(path.as_ptr(), dialog.lpstrFile, path.len());
                    }
                    Self::Fill => {
                        for index in 0..dialog.nMaxFile as usize {
                            *dialog.lpstrFile.add(index) = u16::from(b'X');
                        }
                    }
                }
            }
            true
        }
    }

    struct Fixture {
        app: Option<WindowsApp>,
        runtime: Rc<RefCell<FakeRuntimeState>>,
        tray: Rc<RefCell<FakeTrayState>>,
        autostart: Rc<RefCell<FakeAutostartState>>,
        os: Arc<Mutex<FakeWindowsState>>,
        directory: PathBuf,
    }

    impl Fixture {
        fn take_app(&mut self) -> WindowsApp {
            self.app.take().expect("the fixture app is available once")
        }

        fn cleanup(self) {
            let directory = self.directory.clone();
            drop(self);
            let _ = std::fs::remove_dir_all(directory);
        }
    }

    fn fixture_with_log(directory: PathBuf, debug_enabled: bool) -> Fixture {
        std::fs::create_dir_all(&directory).unwrap();
        let runtime = Rc::new(RefCell::new(FakeRuntimeState {
            handles: vec![10, 20],
            session_bulk: true,
            firmware_phase: Phase::Idle,
            ..FakeRuntimeState::default()
        }));
        let tray = Rc::new(RefCell::new(FakeTrayState::default()));
        let autostart = Rc::new(RefCell::new(FakeAutostartState::default()));
        let os = Arc::new(Mutex::new(FakeWindowsState::default()));
        let tray_model = Rc::new(RefCell::new(TrayModel::default()));
        let log = Arc::new(Mutex::new(DebugLog::start(&directory, debug_enabled)));
        let mut instance = SingleInstance::new(Box::new(FakeInstanceLock));
        assert_eq!(instance.acquire(), Acquire::Acquired);

        let app = WindowsApp {
            window: 0x1000usize as HWND,
            taskbar_created: 0x2000,
            tray: Box::new(FakeTray {
                state: Rc::clone(&tray),
            }),
            _gdiplus: None,
            tray_model,
            runtime: Box::new(FakeRuntime {
                state: Rc::clone(&runtime),
            }),
            config_http: None,
            config_jobs: Arc::new(Mutex::new(VecDeque::new())),
            config_replies: HashMap::new(),
            config_connected: Arc::new(AtomicBool::new(false)),
            autostart: Box::new(FakeAutostart {
                state: Rc::clone(&autostart),
            }),
            _single_instance: instance,
            log,
            os: Arc::new(FakeWindowsApi {
                state: Arc::clone(&os),
            }),
            choose_firmware: Box::new(|_| None),
            device_notification: 0x3000usize as HDEVNOTIFY,
            suspend_notification: 0x4000,
            display_notification: 0x5000,
            clipboard_listener: true,
            com_initialized: true,
            last_tick: 0,
            in_beat: false,
            dispatching: 0,
            shutting_down: false,
        };
        Fixture {
            app: Some(app),
            runtime,
            tray,
            autostart,
            os,
            directory,
        }
    }

    fn fixture() -> Fixture {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let ordinal = NEXT.fetch_add(1, Ordering::Relaxed);
        fixture_with_log(
            std::env::temp_dir().join(format!(
                "deskhopplus-windows-app-{}-{ordinal}",
                std::process::id()
            )),
            true,
        )
    }

    fn scripted_directory(label: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "deskhopplus-windows-startup-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn directory_log_text(directory: &Path) -> String {
        std::fs::read_to_string(directory.join("helper.log")).unwrap_or_default()
    }

    fn startup_error(result: Result<Box<WindowsApp>, String>) -> String {
        result.err().expect("startup unexpectedly succeeded")
    }

    fn answer(status: u8, value: &[u8]) -> Answer {
        let mut answer = Answer {
            ok: status == 0,
            status,
            value: [0; crate::core::DH_CFG_VALUE_SLOT],
        };
        answer.value[..value.len()].copy_from_slice(value);
        answer
    }

    fn log_text(fixture: &Fixture) -> String {
        std::fs::read_to_string(fixture.directory.join("helper.log")).unwrap_or_default()
    }

    #[test]
    fn a_poisoned_config_queue_fails_without_panicking_the_http_thread() {
        let queue = Mutex::new(VecDeque::<u8>::new());
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = queue.lock().expect("the fixture owns the mutex");
            panic!("poison the mutex");
        }));

        assert!(!enqueue_while_unpoisoned(&queue, 7));
        assert!(queue.lock().is_err());
    }

    #[test]
    fn hwnd_dependent_cleanup_precedes_window_destruction() {
        let destroy = SHUTDOWN_ACTIONS
            .iter()
            .position(|action| *action == ShutdownAction::DestroyWindow)
            .expect("shutdown destroys the window");
        for action in [
            ShutdownAction::RemoveClipboardListener,
            ShutdownAction::UnregisterNotifications,
            ShutdownAction::DetachTray,
        ] {
            let position = SHUTDOWN_ACTIONS
                .iter()
                .position(|candidate| *candidate == action)
                .expect("every shutdown action is present");
            assert!(position < destroy, "{action:?} ran after DestroyWindow");
        }
        assert_eq!(
            SHUTDOWN_ACTIONS.last(),
            Some(&ShutdownAction::UninitializeCom)
        );
    }

    #[test]
    fn window_and_known_folder_helpers_cover_success_and_windows_failures() {
        let window = create_window_with(&FakeWindowApi {
            module: 7usize as HMODULE,
            registration: 1,
            error: 0,
            window: 0x1000usize as HWND,
        })
        .unwrap();
        assert_eq!(window as usize, 0x1000);

        let already_registered = create_window_with(&FakeWindowApi {
            module: 7usize as HMODULE,
            registration: 0,
            error: ERROR_CLASS_ALREADY_EXISTS,
            window: 0x1000usize as HWND,
        })
        .unwrap();
        assert_eq!(already_registered as usize, 0x1000);

        assert_eq!(
            create_window_with(&FakeWindowApi {
                module: 7usize as HMODULE,
                registration: 0,
                error: 5,
                window: 0x1000usize as HWND,
            })
            .unwrap_err(),
            "RegisterClassW failed with Win32 error 5"
        );
        assert_eq!(
            create_window_with(&FakeWindowApi {
                module: 7usize as HMODULE,
                registration: 1,
                error: 6,
                window: ptr::null_mut(),
            })
            .unwrap_err(),
            "CreateWindowExW failed with Win32 error 6"
        );

        let native = [
            u16::from(b'C'),
            u16::from(b':'),
            u16::from(b'\\'),
            u16::from(b'd'),
            u16::from(b'a'),
            u16::from(b't'),
            u16::from(b'a'),
            0,
        ];
        let succeeded = FakeKnownFolderApi {
            status: S_OK,
            folder: native.as_ptr().cast_mut(),
            environment: None,
            temp: Path::new("fallback"),
            freed: std::cell::Cell::new(false),
        };
        assert_eq!(
            application_directory_with(&succeeded),
            PathBuf::from("C:\\data").join("deskhopplus")
        );
        assert!(succeeded.freed.get());

        let environment = FakeKnownFolderApi {
            status: -1,
            folder: ptr::null_mut(),
            environment: Some(OsString::from("D:\\profile")),
            temp: Path::new("fallback"),
            freed: std::cell::Cell::new(false),
        };
        assert_eq!(
            application_directory_with(&environment),
            PathBuf::from("D:\\profile").join("deskhopplus")
        );
        assert!(!environment.freed.get());

        let temporary = FakeKnownFolderApi {
            status: S_OK,
            folder: ptr::null_mut(),
            environment: None,
            temp: Path::new("C:\\temp"),
            freed: std::cell::Cell::new(false),
        };
        assert_eq!(
            application_directory_with(&temporary),
            PathBuf::from("C:\\temp").join("deskhopplus")
        );
        assert!(!temporary.freed.get());
    }

    #[test]
    fn firmware_dialog_handles_cancel_selection_and_missing_termination() {
        assert_eq!(
            choose_firmware_with(ptr::null_mut(), &FakeFirmwareDialogApi::Cancel),
            None
        );
        let selected: Vec<u16> = "C:\\firmware.uf2\0".encode_utf16().collect();
        assert_eq!(
            choose_firmware_with(ptr::null_mut(), &FakeFirmwareDialogApi::Select(selected)),
            Some(PathBuf::from("C:\\firmware.uf2"))
        );
        assert_eq!(
            choose_firmware_with(ptr::null_mut(), &FakeFirmwareDialogApi::Fill),
            None
        );
    }

    #[test]
    fn start_attaches_trays_starts_the_runtime_and_arms_the_window_timer() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();

        app.start();

        assert_eq!(
            fixture.tray.borrow().calls[0],
            format!("attach:{}", app.window as usize)
        );
        assert_eq!(fixture.runtime.borrow().calls, ["start"]);
        assert!(
            fixture
                .os
                .lock()
                .unwrap()
                .calls
                .contains(&format!("timer:{}:1:250", app.window as usize))
        );
        assert_eq!(fixture.tray.borrow().syncs.len(), 2);
        fixture.cleanup();
    }

    #[test]
    fn run_loop_pumps_and_dispatches_queued_messages_before_returning_the_quit_code() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        app.window = 0x1000usize as HWND;
        fixture
            .os
            .lock()
            .unwrap()
            .wait_results
            .extend([WAIT_OBJECT_0, WAIT_OBJECT_0 + 2]);
        fixture.os.lock().unwrap().messages.push_back(FakeMessage {
            message: WM_QUIT,
            w_param: 9,
        });

        assert_eq!(app.run_loop(), 9);

        assert!(
            fixture
                .runtime
                .borrow()
                .calls
                .iter()
                .any(|call| call == "pump")
        );
        assert!(!fixture.tray.borrow().syncs.is_empty());
        fixture.cleanup();
    }

    #[test]
    fn run_loop_translates_and_dispatches_every_message_until_wm_quit() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        fixture
            .os
            .lock()
            .unwrap()
            .wait_results
            .push_back(WAIT_OBJECT_0 + 2);
        fixture.os.lock().unwrap().messages.extend([
            FakeMessage {
                message: WM_APP + 9,
                w_param: 0,
            },
            FakeMessage {
                message: WM_QUIT,
                w_param: 3,
            },
        ]);

        assert_eq!(app.run_loop(), 3);

        let calls = fixture.os.lock().unwrap().calls.clone();
        assert!(calls.contains(&format!("translate:{}", WM_APP + 9)));
        assert!(calls.contains(&format!("dispatch:{}", WM_APP + 9)));
        fixture.cleanup();
    }

    #[test]
    fn run_loop_handles_an_empty_message_queue_before_the_quit_message() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        fixture
            .os
            .lock()
            .unwrap()
            .wait_results
            .extend([WAIT_OBJECT_0 + 2, WAIT_OBJECT_0 + 2]);
        fixture.os.lock().unwrap().messages_on_wait.extend([
            Vec::new(),
            vec![FakeMessage {
                message: WM_QUIT,
                w_param: 5,
            }],
        ]);

        assert_eq!(app.run_loop(), 5);
        assert!(
            fixture
                .os
                .lock()
                .unwrap()
                .calls
                .contains(&"peek:empty".to_owned())
        );
        fixture.cleanup();
    }

    #[test]
    fn run_with_app_maps_startup_failure_and_owns_a_successful_lifecycle() {
        let _guard = APP_POINTER_TEST_LOCK.lock().unwrap();
        assert_eq!(run_with_app(Err("startup failed".to_owned())), 1);
        assert!(APP_POINTER.load(Ordering::Acquire).is_null());

        let mut fixture = fixture();
        let app = fixture.take_app();
        fixture
            .os
            .lock()
            .unwrap()
            .wait_results
            .push_back(WAIT_OBJECT_0 + 2);
        fixture.os.lock().unwrap().messages.push_back(FakeMessage {
            message: WM_QUIT,
            w_param: 11,
        });

        assert_eq!(run_with_app(Ok(Box::new(app))), 11);
        assert!(fixture.runtime.borrow().calls.contains(&"start".to_owned()));
        assert!(
            fixture
                .os
                .lock()
                .unwrap()
                .calls
                .contains(&"uninitialize-com".to_owned())
        );
        assert!(APP_POINTER.load(Ordering::Acquire).is_null());
        fixture.cleanup();
    }

    #[test]
    fn entropy_fills_from_windows_and_refuses_to_continue_without_a_source() {
        let mut bytes = [0u8; 32];
        production_entropy()(&mut bytes);

        fn refuse() -> ! {
            panic!("the required random source stopped");
        }

        assert!(
            std::panic::catch_unwind(|| {
                let mut refused = [0u8; 32];
                fill_required(&mut RefusingRandom, &mut refused, refuse)
            })
            .is_err()
        );
    }

    #[test]
    fn beat_ignores_reentry_and_updates_inner_outer_and_http_state() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        let http = Rc::new(RefCell::new(FakeConfigHttpState {
            port: 45_000,
            idle: true,
            ..FakeConfigHttpState::default()
        }));
        app.config_http = Some(Box::new(FakeConfigHttp {
            state: Rc::clone(&http),
        }));

        app.in_beat = true;
        app.beat(TICK_MS, false);
        assert!(fixture.runtime.borrow().calls.is_empty());
        app.in_beat = false;

        app.last_tick = 0;
        app.beat(TICK_MS, true);
        assert_eq!(
            fixture.runtime.borrow().calls,
            ["pump", &format!("nested:{TICK_MS}")]
        );
        assert!(app.config_connected.load(Ordering::Acquire));
        assert_eq!(http.borrow().idle_queries, [CONFIG_IDLE_MS]);
        assert_eq!(http.borrow().stops, 1);
        assert!(app.config_http.is_none());
        assert!(log_text(&fixture).contains("config page: stopped"));

        let close = Rc::new(RefCell::new(FakeConfigHttpState {
            close: true,
            idle: false,
            ..FakeConfigHttpState::default()
        }));
        app.config_http = Some(Box::new(FakeConfigHttp {
            state: Rc::clone(&close),
        }));
        app.last_tick = 0;
        app.beat(TICK_MS, false);
        assert_eq!(close.borrow().stops, 1);
        assert!(
            fixture
                .runtime
                .borrow()
                .calls
                .iter()
                .any(|call| call == "tick:250")
        );
        fixture.cleanup();
    }

    #[test]
    fn queued_config_requests_refuse_failures_and_return_board_answers() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        let accepted = Reply::new_for_test();
        let refused = Reply::new_for_test();
        app.config_jobs.lock().unwrap().extend([
            ConfigJob {
                request: ApiRequest {
                    method: "GET".to_owned(),
                    target: "/api/field?id=7".to_owned(),
                    body: String::new(),
                },
                reply: accepted.clone(),
            },
            ConfigJob {
                request: ApiRequest {
                    method: "POST".to_owned(),
                    target: "/api/save".to_owned(),
                    body: String::new(),
                },
                reply: refused.clone(),
            },
        ]);
        fixture
            .runtime
            .borrow_mut()
            .config_results
            .extend([Ok(42), Err("synthetic refusal".to_owned())]);

        assert_eq!(app.handle_message(app.window, CONFIG_JOBS_MESSAGE, 0, 0), 0);

        assert_eq!(
            refused.answer_for_test().as_deref(),
            Some(r#"{"status":4,"detail":"synthetic refusal"}"#)
        );
        fixture
            .runtime
            .borrow_mut()
            .config_answers
            .extend([(42, answer(0, &[9, 8])), (404, answer(0, &[1]))]);
        app.drain_config_answers();
        assert_eq!(
            accepted.answer_for_test().as_deref(),
            Some(r#"{"status":0,"value":[9,8,0,0,0,0,0,0]}"#)
        );
        assert!(app.config_replies.is_empty());

        let mut fallback = FakeRuntime {
            state: Rc::new(RefCell::new(FakeRuntimeState::default())),
        };
        assert_eq!(
            AppRuntime::begin_config_request(
                &mut fallback,
                &ApiRequest {
                    method: "GET".to_owned(),
                    target: "/api/state".to_owned(),
                    body: String::new(),
                },
            )
            .unwrap_err(),
            "no synthetic config result"
        );
        fixture.cleanup();
    }

    #[test]
    fn config_submission_posts_ready_jobs_and_refuses_a_poisoned_queue() {
        let ready = Mutex::new(VecDeque::new());
        let os = FakeWindowsApi {
            state: Arc::new(Mutex::new(FakeWindowsState::default())),
        };
        let accepted = Reply::new_for_test();
        submit_config_request(
            &ready,
            &os,
            0x1000usize as HWND,
            ApiRequest {
                method: "GET".to_owned(),
                target: "/api/field?id=7".to_owned(),
                body: String::new(),
            },
            accepted,
        );
        assert_eq!(ready.lock().unwrap().len(), 1);
        assert!(
            os.state
                .lock()
                .unwrap()
                .calls
                .contains(&format!("post:4096:{CONFIG_JOBS_MESSAGE}"))
        );

        let poisoned = Mutex::new(VecDeque::<ConfigJob>::new());
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = poisoned.lock().expect("the fixture owns the queue");
            panic!("poison the config queue");
        }));
        let refused = Reply::new_for_test();
        submit_config_request(
            &poisoned,
            &os,
            0x1000usize as HWND,
            ApiRequest {
                method: "POST".to_owned(),
                target: "/api/save".to_owned(),
                body: String::new(),
            },
            refused.clone(),
        );
        assert_eq!(
            refused.answer_for_test().as_deref(),
            Some(r#"{"status":4,"detail":"the config request queue is unavailable"}"#)
        );
    }

    #[test]
    fn config_page_installation_reports_failure_without_replacing_the_slot() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        let http = Rc::new(RefCell::new(FakeConfigHttpState {
            start_result: false,
            ..FakeConfigHttpState::default()
        }));

        app.install_config_http(FakeConfigHttp {
            state: Rc::clone(&http),
        });

        assert_eq!(http.borrow().starts, 1);
        assert!(app.config_http.is_none());
        assert!(log_text(&fixture).contains("config page: not started"));
        app.open_started_config_page();
        assert!(fixture.os.lock().unwrap().calls.is_empty());
        fixture.cleanup();
    }

    #[test]
    fn config_page_round_trips_a_board_answer_through_the_real_http_server() {
        let _guard = CONFIG_PAGE_TEST_LOCK.lock().unwrap();
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        app.start_config_page();
        assert!(
            app.config_http
                .as_ref()
                .is_some_and(|http| http.port() != 0)
        );
        app.config_http
            .take()
            .expect("the initial config page starts")
            .stop();

        let stale = Rc::new(RefCell::new(FakeConfigHttpState {
            port: 0,
            ..FakeConfigHttpState::default()
        }));
        app.config_http = Some(Box::new(FakeConfigHttp {
            state: Rc::clone(&stale),
        }));
        fixture
            .runtime
            .borrow_mut()
            .config_results
            .push_back(Ok(42));
        fixture
            .runtime
            .borrow_mut()
            .config_answers
            .push_back((42, answer(0, &[9, 8])));

        app.open_config_page();

        assert_eq!(stale.borrow().stops, 1);
        let port = app
            .config_http
            .as_ref()
            .expect("the real config server starts")
            .port();
        assert_ne!(port, 0);
        let client = std::thread::spawn(move || {
            use std::io::{Read, Write};

            let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            stream
                .write_all(b"POST /api/field?id=7 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if fixture
                .os
                .lock()
                .unwrap()
                .calls
                .contains(&format!("post:4096:{CONFIG_JOBS_MESSAGE}"))
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the config server did not submit its request"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        assert_eq!(app.handle_message(app.window, CONFIG_JOBS_MESSAGE, 0, 0), 0);
        let response = client.join().unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains(r#"{"status":0,"value":[9,8,0,0,0,0,0,0]}"#));
        app.config_connected.store(true, Ordering::Release);
        let state_client = std::thread::spawn(move || {
            use std::io::{Read, Write};

            let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            stream
                .write_all(b"GET /api/state HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        });
        let state_response = state_client.join().unwrap();
        assert!(state_response.starts_with("HTTP/1.1 200 OK"));
        assert!(state_response.contains(r#"{"connected":1}"#));
        app.shutdown();
        fixture.cleanup();
    }

    #[test]
    fn window_messages_reach_the_runtime_tray_and_lifecycle_handlers() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        let window = app.window;

        assert_eq!(app.handle_message(window, app.taskbar_created, 0, 0), 0);
        assert_eq!(fixture.tray.borrow().calls, ["detach", "attach:4096"]);

        app.dispatching = 0;
        app.last_tick = now_ms().wrapping_sub(TICK_MS);
        assert_eq!(app.handle_message(window, WM_TIMER, BEAT_TIMER_ID, 0), 0);
        assert!(
            fixture
                .runtime
                .borrow()
                .calls
                .iter()
                .any(|call| call.starts_with("nested:"))
        );
        app.last_tick = now_ms().wrapping_sub(TICK_MS);
        app.dispatching = WM_TIMER;
        assert_eq!(
            app.handle_message(window, WM_TIMER, MENU_READ_TIMER_ID, 0),
            0
        );
        assert!(
            fixture
                .runtime
                .borrow()
                .calls
                .iter()
                .any(|call| call.starts_with("tick:"))
        );
        fixture
            .tray
            .borrow_mut()
            .messages
            .push_back("promoted".to_owned());
        assert_eq!(
            app.handle_message(window, WM_TIMER, TRAY_PROMOTE_TIMER_ID, 0),
            0
        );
        assert_eq!(app.handle_message(window, WM_TIMER, 999, 0), 0);
        assert!(fixture.tray.borrow().calls.contains(&"timer".to_owned()));
        assert!(log_text(&fixture).contains("promoted"));

        assert_eq!(
            app.handle_message(window, WM_DEVICECHANGE, DBT_DEVICEARRIVAL as usize, 0),
            1
        );
        assert_eq!(
            app.handle_message(
                window,
                WM_DEVICECHANGE,
                DBT_DEVICEREMOVECOMPLETE as usize,
                0
            ),
            1
        );
        assert_eq!(app.handle_message(window, WM_DEVICECHANGE, 0, 0), 1);
        assert_eq!(app.handle_message(window, WM_CLIPBOARDUPDATE, 0, 0), 0);
        assert_eq!(
            app.handle_message(window, CLIPBOARD_READ_DONE_MESSAGE, 0, 0),
            0
        );
        assert_eq!(app.handle_message(window, WM_POWERBROADCAST, 0x4, 0), 1);

        fixture.tray.borrow_mut().callback = Some(TrayCommand::AbortSend);
        assert_eq!(app.handle_message(window, TRAY_CALLBACK_MESSAGE, 0, 123), 0);
        assert!(
            fixture
                .runtime
                .borrow()
                .calls
                .contains(&"abort-send".to_owned())
        );
        assert_eq!(app.handle_message(window, TRAY_CALLBACK_MESSAGE, 0, 0), 0);

        assert_eq!(app.handle_message(window, WM_CLOSE, 0, 0), 0);
        assert_eq!(app.handle_message(window, WM_ENDSESSION, 0, 0), 0);
        assert_eq!(app.handle_message(window, WM_APP + 77, 1, 2), -17);
        assert_eq!(app.handle_message(window, WM_DESTROY, 0, 0), 0);
        assert!(app.window.is_null());
        assert_eq!(app.handle_message(window, WM_DESTROY, 0, 0), 0);

        let calls = fixture.os.lock().unwrap().calls.clone();
        assert!(calls.contains(&"quit:0".to_owned()));
        assert!(calls.contains(&format!("default:4096:{}:1:2", WM_APP + 77)));
        fixture.cleanup();
    }

    #[test]
    fn power_events_log_sleep_wake_and_each_display_state() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();

        for event in [0x4, 0x12, 0x7, 0x99] {
            app.handle_power(event, 0);
        }

        let mut storage = [0u8; 64];
        let setting = storage.as_mut_ptr().cast::<POWERBROADCAST_SETTING>();
        unsafe {
            (*setting).DataLength = 4;
            for state in [0u32, 1, 2, 99] {
                std::ptr::copy_nonoverlapping(
                    state.to_ne_bytes().as_ptr(),
                    (*setting).Data.as_ptr().cast_mut(),
                    4,
                );
                app.handle_power(0x8013, setting as isize);
            }
            (*setting).DataLength = 2;
            app.handle_power(0x8013, setting as isize);
        }
        app.handle_power(0x8013, 0);

        let log = log_text(&fixture);
        assert!(log.contains("Windows is going to sleep"));
        assert!(log.contains("Windows woke up (PBT_APMRESUMEAUTOMATIC)"));
        assert!(log.contains("Windows woke up for the user"));
        for word in ["screen off", "screen on", "screen dimmed", "screen state ?"] {
            assert!(log.contains(word), "missing {word}");
        }
        assert!(
            fixture
                .runtime
                .borrow()
                .calls
                .iter()
                .filter(|call| call.starts_with("power:"))
                .count()
                >= 10
        );
        fixture.cleanup();
    }

    #[test]
    fn tray_commands_cover_files_transfers_autostart_debug_page_firmware_and_quit() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        let http = Rc::new(RefCell::new(FakeConfigHttpState {
            port: 45_123,
            ..FakeConfigHttpState::default()
        }));
        app.config_http = Some(Box::new(FakeConfigHttp {
            state: Rc::clone(&http),
        }));
        app.choose_firmware = Box::new(|_| None);

        let offer = FileOffer {
            id: 7,
            total: 5,
            files: vec![FileEntry {
                name: "a.txt".to_owned(),
                size: 5,
            }],
        };
        app.tray_model.borrow_mut().ask_about_files(&offer);
        app.execute_command(TrayCommand::AcceptFiles);
        app.tray_model.borrow_mut().ask_about_files(&offer);
        app.execute_command(TrayCommand::DeclineFiles);
        app.execute_command(TrayCommand::AcceptFiles);
        app.execute_command(TrayCommand::DeclineFiles);
        app.execute_command(TrayCommand::AbortReceive);
        app.execute_command(TrayCommand::AbortSend);

        app.execute_command(TrayCommand::Autostart);
        assert!(fixture.autostart.borrow().enabled);
        app.execute_command(TrayCommand::Autostart);
        assert!(!fixture.autostart.borrow().enabled);

        app.execute_command(TrayCommand::DebugLogging);
        assert!(!app.log.lock().unwrap().enabled());
        app.execute_command(TrayCommand::DebugLogging);
        assert!(app.log.lock().unwrap().enabled());

        app.execute_command(TrayCommand::ConfigPage);
        assert!(
            fixture
                .os
                .lock()
                .unwrap()
                .calls
                .contains(&"shell:4096:http://127.0.0.1:45123/".to_owned())
        );
        app.execute_command(TrayCommand::UpdateFirmware);
        app.execute_command(TrayCommand::Quit);

        {
            let runtime = fixture.runtime.borrow();
            assert!(runtime.calls.contains(&"accept:7".to_owned()));
            assert!(runtime.calls.contains(&"decline:7".to_owned()));
            assert!(runtime.calls.contains(&"abort-receive".to_owned()));
            assert!(runtime.calls.contains(&"abort-send".to_owned()));
        }
        assert_eq!(fixture.autostart.borrow().calls, ["enable", "disable"]);
        assert!(
            fixture
                .os
                .lock()
                .unwrap()
                .calls
                .contains(&"quit:0".to_owned())
        );
        assert!(log_text(&fixture).contains("firmware: no file chosen"));
        fixture.cleanup();
    }

    #[test]
    fn firmware_choices_cover_busy_cancel_read_failure_runtime_rejection_and_start() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        let firmware = fixture.directory.join("firmware.uf2");
        std::fs::write(&firmware, [1, 2, 3]).unwrap();

        fixture.runtime.borrow_mut().firmware_phase = Phase::Beginning;
        let chosen = firmware.clone();
        app.choose_firmware = Box::new(move |_| Some(chosen.clone()));
        assert_eq!(
            (app.choose_firmware)(ptr::null_mut()),
            Some(firmware.clone())
        );
        app.start_firmware_update();
        assert!(
            !fixture
                .runtime
                .borrow()
                .calls
                .contains(&"firmware".to_owned())
        );

        fixture.runtime.borrow_mut().firmware_phase = Phase::Failed;
        app.choose_firmware = Box::new(|_| None);
        app.start_firmware_update();

        fixture.runtime.borrow_mut().firmware_phase = Phase::Idle;
        let missing = fixture.directory.join("missing-firmware.uf2");
        app.choose_firmware = Box::new(move |_| Some(missing.clone()));
        app.start_firmware_update();

        let chosen = firmware;
        app.choose_firmware = Box::new(move |_| Some(chosen.clone()));
        fixture
            .runtime
            .borrow_mut()
            .firmware_result
            .replace(Err("synthetic board refusal".to_owned()));
        app.start_firmware_update();

        fixture.runtime.borrow_mut().firmware_result.replace(Ok(()));
        app.start_firmware_update();

        assert_eq!(fixture.runtime.borrow().firmware_bytes, [1, 2, 3]);
        let log = log_text(&fixture);
        assert!(log.contains("firmware: a push is already running"));
        assert!(log.contains("firmware: no file chosen"));
        assert!(log.contains("firmware: the file could not be opened"));
        assert!(log.contains("firmware: synthetic board refusal"));
        let events = fixture
            .tray
            .borrow()
            .syncs
            .iter()
            .flat_map(|(_, events)| events.iter())
            .any(|event| matches!(event, PresenceEvent::Balloon { warning: true, .. }));
        assert!(
            events,
            "the firmware rejection must be announced through the tray"
        );
        fixture.cleanup();
    }

    #[test]
    fn opening_the_config_page_logs_shell_failure_and_ignores_an_unbound_page() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        let http = Rc::new(RefCell::new(FakeConfigHttpState {
            port: 45_321,
            ..FakeConfigHttpState::default()
        }));
        app.config_http = Some(Box::new(FakeConfigHttp {
            state: Rc::clone(&http),
        }));
        fixture.os.lock().unwrap().shell_result = 5;

        app.open_config_page();
        assert!(
            log_text(&fixture)
                .contains("could not open the config page in a browser; it is at 127.0.0.1:45321")
        );

        fixture.cleanup();
    }

    #[test]
    fn debug_logging_toggle_reports_save_failures_and_tolerates_a_poisoned_log() {
        let mut fixture = fixture();
        let mut app = fixture.take_app();
        let blocker = fixture.directory.join("not-a-directory");
        std::fs::write(&blocker, []).unwrap();
        app.log = Arc::new(Mutex::new(DebugLog::start(&blocker, false)));

        app.toggle_debug_logging();
        assert!(app.log.lock().unwrap().enabled());

        let log = Arc::clone(&app.log);
        let _ = std::thread::spawn(move || {
            let _held = log.lock().unwrap();
            panic!("poison debug log");
        })
        .join();
        app.toggle_debug_logging();
        fixture.cleanup();
    }

    #[test]
    fn shutdown_runs_each_platform_action_once_and_skips_absent_resources() {
        let mut stopping_fixture = fixture();
        let mut app = stopping_fixture.take_app();
        let stopping = Rc::new(RefCell::new(FakeConfigHttpState::default()));
        app.config_http = Some(Box::new(FakeConfigHttp {
            state: Rc::clone(&stopping),
        }));

        app.shutdown();
        let first_calls = stopping_fixture.os.lock().unwrap().calls.clone();
        app.shutdown();

        assert_eq!(first_calls, stopping_fixture.os.lock().unwrap().calls);
        assert_eq!(stopping.borrow().stops, 1);
        assert!(first_calls.contains(&"clipboard-listener:4096".to_owned()));
        assert!(first_calls.contains(&"device-notification:12288".to_owned()));
        assert!(first_calls.contains(&"suspend-notification:16384".to_owned()));
        assert!(first_calls.contains(&"power-notification:20480".to_owned()));
        assert!(first_calls.contains(&"destroy:4096".to_owned()));
        assert!(first_calls.contains(&"uninitialize-com".to_owned()));
        assert!(
            stopping_fixture
                .runtime
                .borrow()
                .calls
                .contains(&"stop".to_owned())
        );
        assert!(
            stopping_fixture
                .runtime
                .borrow()
                .calls
                .contains(&"shutdown".to_owned())
        );
        assert!(
            stopping_fixture
                .tray
                .borrow()
                .calls
                .contains(&"detach".to_owned())
        );

        let mut empty = fixture();
        let mut empty_app = empty.take_app();
        empty_app.window = ptr::null_mut();
        empty_app.clipboard_listener = false;
        empty_app.device_notification = ptr::null_mut();
        empty_app.suspend_notification = 0;
        empty_app.display_notification = 0;
        empty_app.com_initialized = false;
        empty_app.shutdown();
        assert!(empty.os.lock().unwrap().calls.is_empty());
        empty.cleanup();
        stopping_fixture.cleanup();
    }

    #[test]
    fn window_proc_delegates_unknown_and_unregistered_windows() {
        let _guard = APP_POINTER_TEST_LOCK.lock().unwrap();
        assert_eq!(
            unsafe { window_proc(ptr::null_mut(), WM_APP + 77, 0, 0,) },
            0
        );
        assert_eq!(
            dispatch_window_message(None, ptr::null_mut(), WM_APP + 77, 0, 0),
            0
        );

        let mut fixture = fixture();
        let mut app = fixture.take_app();
        let window = app.window;
        APP_POINTER.store(&mut app, Ordering::Release);
        assert_eq!(unsafe { window_proc(window, WM_APP + 77, 0, 0) }, -17);
        APP_POINTER.store(ptr::null_mut(), Ordering::Release);

        assert_eq!(
            dispatch_window_message(Some(&mut app), window, WM_APP + 77, 4, 9),
            -17
        );
        assert_eq!(
            dispatch_window_message(
                Some(&mut app),
                (window as usize + 1) as HWND,
                WM_APP + 77,
                0,
                0,
            ),
            0
        );
        assert!(
            fixture
                .os
                .lock()
                .unwrap()
                .calls
                .contains(&format!("default:4096:{}:4:9", WM_APP + 77))
        );
        fixture.cleanup();
    }

    #[test]
    fn small_windows_helpers_cover_empty_and_nonempty_values_and_poisoning() {
        assert_eq!(hex(&[]), "");
        assert_eq!(hex(&[0, 1, 15, 255]), "00010fff");
        assert_eq!(wide("A\u{1f600}"), [0x41, 0xd83d, 0xde00, 0]);
        let _ = now_ms();

        let fixture = fixture();
        write_log(&fixture.app.as_ref().unwrap().log, "recorded");
        assert!(log_text(&fixture).contains("recorded"));
        let log = Arc::clone(&fixture.app.as_ref().unwrap().log);
        let poisoned = Arc::clone(&log);
        let _ = std::thread::spawn(move || {
            let _held = poisoned.lock().unwrap();
            panic!("poison write log");
        })
        .join();
        write_log(&log, "ignored");
        fixture.cleanup();
    }

    #[test]
    fn system_windows_api_smoke_paths_are_safe_with_null_handles() {
        let api = SystemWindowsAppApi;
        api.set_timer(ptr::null_mut(), 99, 0);
        let _ = api.wait(&[], 0, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        let invalid = [ptr::null_mut()];
        let _ = api.wait(&invalid, 0, QS_ALLINPUT, MWMO_INPUTAVAILABLE);

        let mut message = MSG {
            message: WM_APP + 123,
            ..MSG::default()
        };
        let _ = api.peek_message(&mut message);
        api.translate_message(&message);
        api.dispatch_message(&message);
        assert_eq!(api.def_window_proc(ptr::null_mut(), WM_APP + 123, 0, 0), 0);
        api.post_quit(0);
        let _ = api.peek_message(&mut message);
        let _ = api.post_message(ptr::null_mut(), WM_APP + 123);
        let _ = api.shell_execute(ptr::null_mut(), &wide(""));
        api.remove_clipboard_listener(ptr::null_mut());
        api.unregister_device_notification(ptr::null_mut());
        api.unregister_suspend_notification(0);
        api.unregister_power_notification(0);
        api.destroy_window(ptr::null_mut());

        std::thread::spawn(|| {
            let com = unsafe { OleInitialize(ptr::null()) };
            assert!(com >= 0, "the fresh test thread initializes COM");
            SystemWindowsAppApi.uninitialize_com();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn windows_platform_callbacks_reach_the_tray_and_log() {
        let fixture = fixture();
        let directory = fixture.directory.clone();
        let tray = Rc::new(RefCell::new(TrayModel::default()));
        let log = Arc::clone(&fixture.app.as_ref().unwrap().log);
        let mut secrets = SecretStore::new(&directory, DpapiProtection, BcryptRandom);
        let identity = HelperSecrets::load_identity(&mut secrets).unwrap();
        assert_eq!(identity.backend, IdentityBackend::Dpapi);
        assert!(HelperSecrets::save_board_key(&mut secrets, &[7; 64]));
        assert_eq!(HelperSecrets::load_board_key(&mut secrets), [7; 64]);
        let mut platform = WindowsPlatform {
            secrets: Box::new(secrets),
            tray: Rc::clone(&tray),
            log: Arc::clone(&log),
        };
        let offer = FileOffer {
            id: 4,
            total: 10,
            files: vec![FileEntry {
                name: "one.bin".to_owned(),
                size: 10,
            }],
        };

        assert!(!RuntimePlatform::store_board_key(&mut platform, &[]));
        RuntimePlatform::show_state(&mut platform, 23);
        RuntimePlatform::ask_about_files(&mut platform, &offer);
        RuntimePlatform::withdraw_file_question(&mut platform, 4);
        RuntimePlatform::tell_user(&mut platform, "user message");
        RuntimePlatform::tell_news(&mut platform, "news message");
        RuntimePlatform::show_peer(&mut platform, true);
        RuntimePlatform::show_progress(&mut platform, 5, 10);
        RuntimePlatform::show_sending(&mut platform, true);
        RuntimePlatform::show_firmware(&mut platform, 1, 2);
        RuntimePlatform::note_firmware(&mut platform, "firmware message", true);
        RuntimePlatform::log(&mut platform, "platform log");

        let view = tray.borrow().view();
        assert_eq!(view.state, 23);
        assert!(view.sending);
        assert_eq!(view.progress_received, 5);
        assert_eq!(view.firmware_line, "firmware message");
        assert!(log_text(&fixture).contains("platform log"));
        fixture.cleanup();
    }

    #[test]
    fn windows_secret_store_adapter_propagates_identity_loading_failures() {
        let directory = scripted_directory("secret-load-failure");
        let mut secrets = SecretStore::new(directory, DpapiProtection, RefusingRandom);

        let error = HelperSecrets::load_identity(&mut secrets)
            .err()
            .expect("identity loading unexpectedly succeeded");
        assert_eq!(error, "the random source refused a helper private key");
    }

    #[test]
    fn logged_autostart_platform_delegates_without_running_a_registration_command() {
        let fixture = fixture();
        let log = Arc::clone(&fixture.app.as_ref().unwrap().log);
        let mut platform = LoggedAutostartPlatform {
            inner: WinAutostartPlatform::with_entry_name("deskhopplus-test-entry"),
            log,
        };

        assert!(!AutostartPlatform::current_exe(&mut platform).is_empty());
        let _ = AutostartPlatform::launched_by_autostart(&mut platform);
        assert!(!AutostartPlatform::write(
            &mut platform,
            Mechanism::None,
            "helper.exe"
        ));
        assert!(!AutostartPlatform::reads_back(
            &mut platform,
            Mechanism::None,
            "helper.exe"
        ));
        AutostartPlatform::remove(&mut platform, Mechanism::None);
        AutostartPlatform::log(&mut platform, "autostart log");

        assert!(log_text(&fixture).contains("autostart log"));
        fixture.cleanup();
    }

    #[test]
    fn real_runtime_and_generic_autostart_adapters_cover_every_delegation() {
        struct TestAutostartPlatform {
            exe: String,
            writes: usize,
            removes: usize,
        }

        impl AutostartPlatform for TestAutostartPlatform {
            fn current_exe(&mut self) -> String {
                self.exe.clone()
            }

            fn launched_by_autostart(&mut self) -> bool {
                false
            }

            fn write(&mut self, mechanism: Mechanism, _exe: &str) -> bool {
                self.writes += 1;
                mechanism == Mechanism::LogonTask
            }

            fn reads_back(&mut self, mechanism: Mechanism, _exe: &str) -> bool {
                mechanism == Mechanism::LogonTask
            }

            fn remove(&mut self, _mechanism: Mechanism) {
                self.removes += 1;
            }
        }

        let fixture = fixture();
        let directory = fixture.directory.clone();
        let tray = Rc::new(RefCell::new(TrayModel::default()));
        let log = Arc::clone(&fixture.app.as_ref().unwrap().log);
        let platform = WindowsPlatform {
            secrets: Box::new(SecretStore::new(&directory, DpapiProtection, BcryptRandom)),
            tray,
            log,
        };
        let identity = SessionIdentity::from_private_key([1; 64], [2; 8], {
            let mut key = [0; 32];
            key[31] = 1;
            key
        });
        fn fill_three(bytes: &mut [u8]) {
            bytes.fill(3);
        }
        fn fill_four(bytes: &mut [u8]) {
            bytes.fill(4);
        }
        fill_three(&mut []);
        fill_four(&mut []);
        let session = HelperSession::new(identity, None, fill_three);
        let clipboard_service = ClipService::without_aead(fill_four, 1024);
        let cursor = CursorPlacement::new(Box::new(WindowsCursorPlatform::default()));
        let clipboard = ClipboardHost::new(WinClipboard::new(ptr::null_mut()));
        let transport = HidTransport::new(Box::new(WinHidBackend::default()));
        let mut runtime = HelperRuntime::new(
            RuntimeParts {
                session,
                transport,
                clipboard_service,
                cursor,
                clipboard,
                platform,
                now_ms: 1,
            },
            directory.join("files"),
        );

        AppRuntime::start(&mut runtime);
        let _ = AppRuntime::hid_wait_handles(&runtime);
        AppRuntime::pump_hid(&mut runtime);
        AppRuntime::tick(&mut runtime, 2);
        AppRuntime::tick_in_nested_loop(&mut runtime, 3);
        let _ = AppRuntime::session_can_send_bulk(&runtime);
        AppRuntime::rescan_hid(&mut runtime);
        AppRuntime::poll_clipboard(&mut runtime);
        AppRuntime::power_event(&mut runtime, 4);
        assert!(
            AppRuntime::begin_config_request(
                &mut runtime,
                &ApiRequest {
                    method: "POST".to_owned(),
                    target: "/api/save".to_owned(),
                    body: String::new(),
                },
            )
            .is_err()
        );
        assert!(AppRuntime::take_config_answers(&mut runtime).is_empty());
        assert_eq!(AppRuntime::firmware_phase(&runtime), Phase::Idle);
        assert!(AppRuntime::start_firmware_update(&mut runtime, &[0]).is_err());
        AppRuntime::accept_files(&mut runtime, 1);
        AppRuntime::decline_files(&mut runtime, 1);
        AppRuntime::abort_receive(&mut runtime);
        AppRuntime::abort_send(&mut runtime);
        AppRuntime::stop_transport(&mut runtime);
        AppRuntime::shutdown(&mut runtime);

        let mut test_platform = TestAutostartPlatform {
            exe: "helper.exe".to_owned(),
            writes: 0,
            removes: 0,
        };
        assert!(!AutostartPlatform::launched_by_autostart(
            &mut test_platform
        ));
        let mut autostart = Autostart::new(directory.join("autostart-test"), test_platform);
        assert!(!AppAutostart::enabled(&autostart));
        AppAutostart::enable(&mut autostart);
        assert!(AppAutostart::enabled(&autostart));
        AppAutostart::disable(&mut autostart);
        assert!(!AppAutostart::enabled(&autostart));
        assert_eq!(autostart.platform().writes, 1);
        assert_eq!(autostart.platform().removes, 1);
        fixture.cleanup();
    }

    #[test]
    fn concrete_tray_and_config_http_adapters_delegate_every_method() {
        let mut tray = WinTray::default();
        AppTray::attach(&mut tray, ptr::null_mut());
        let view = TrayModel::default().view();
        AppTray::sync(&mut tray, &view, &[]);
        AppTray::on_timer(&mut tray);
        assert_eq!(AppTray::on_callback(&mut tray, 0, false, false), None);
        assert!(AppTray::take_messages(&mut tray).is_empty());
        AppTray::detach(&mut tray);

        fn disconnected() -> bool {
            false
        }
        fn ignore_log(_message: &str) {}
        fn ignore_request(_request: ApiRequest, _reply: Reply) {}

        assert!(!disconnected());
        ignore_log("");
        ignore_request(
            ApiRequest {
                method: "GET".to_owned(),
                target: "/".to_owned(),
                body: String::new(),
            },
            Reply::new_for_test(),
        );
        let mut http = ConfigHttp::new("", 0, disconnected, ignore_log, ignore_request);
        assert_eq!(AppConfigHttp::port(&http), 0);
        assert!(AppConfigHttp::start(&mut http));
        assert_ne!(AppConfigHttp::port(&http), 0);
        assert!(AppConfigHttp::idle_for(&http, 0));
        assert!(!AppConfigHttp::idle_for(&http, u64::MAX));
        assert!(!AppConfigHttp::close_asked(&http));
        AppConfigHttp::stop(&mut http);
    }

    #[test]
    fn scripted_startup_wires_every_component_and_shuts_down_cleanly() {
        let directory = scripted_directory("success");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::create_dir_all(directory.join("files").join("1-1")).unwrap();
        std::fs::create_dir_all(directory.join("files").join("2-1")).unwrap();
        std::fs::write(crate::debug_logging::marker(&directory), []).unwrap();
        let mut startup = ScriptedStartup::new(directory.clone());
        let mut saved_secrets = FakeSecrets {
            state: Rc::clone(&startup.secrets),
        };
        assert!(saved_secrets.save_board_key(&[8; 64]));
        assert_eq!(startup.secrets.borrow().saved, [vec![8; 64]]);

        let mut app = WindowsApp::new_with_startup(&mut startup).unwrap();

        assert_eq!(app.window as usize, 0x1000);
        assert_eq!(app.taskbar_created, 0x2000);
        assert_eq!(app.device_notification as usize, 0x3000);
        assert_eq!(app.suspend_notification, 0x4000);
        assert_eq!(app.display_notification, 0x5000);
        assert!(app.clipboard_listener);
        assert!(app.com_initialized);
        assert_eq!(app.last_tick, 0x1234);
        assert_eq!(
            startup.calls.borrow().as_slice(),
            [
                "instance",
                "com",
                "directory",
                "window",
                "taskbar",
                "gdiplus",
                "notifications",
                "secrets",
                "aead",
                "clipboard",
                "listener",
                "files",
                "now",
                "autostart",
                "tray",
                "os",
                "firmware-picker",
            ]
        );
        assert_eq!(startup.autostart.borrow().calls, ["start"]);
        let log = directory_log_text(&directory);
        assert!(log.contains("helper key id: 0303030303030303"));
        assert!(log.contains("helper identity: TPM-backed CNG key"));
        assert!(log.contains("this key could not be written"));
        assert!(log.contains("stored board key found"));
        assert!(log.contains("1 set(s) of files left by a previous run were removed"));
        let clipboard = startup.clipboard(app.window, Arc::clone(&app.log));
        clipboard.log("scripted clipboard log");
        assert!(directory_log_text(&directory).contains("scripted clipboard log"));

        app.shutdown();
        let calls = startup.os.lock().unwrap().calls.clone();
        assert!(calls.contains(&"clipboard-listener:4096".to_owned()));
        assert!(calls.contains(&"device-notification:12288".to_owned()));
        assert!(calls.contains(&"suspend-notification:16384".to_owned()));
        assert!(calls.contains(&"power-notification:20480".to_owned()));
        assert!(calls.contains(&"destroy:4096".to_owned()));
        assert!(calls.contains(&"uninitialize-com".to_owned()));
        assert!(startup.tray.borrow().calls.contains(&"detach".to_owned()));
        drop(app);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn scripted_startup_logs_a_degraded_but_usable_environment() {
        let directory = scripted_directory("degraded");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(crate::debug_logging::marker(&directory), []).unwrap();
        let mut startup = ScriptedStartup::new(directory.clone());
        startup.com_initialized = false;
        startup.gdiplus = false;
        startup.device_notification = ptr::null_mut();
        startup.suspend_notification = 0;
        startup.display_notification = 0;
        startup.secrets.borrow_mut().identity = Some(Ok(scripted_identity(
            true,
            IdentityBackend::Dpapi,
            Some("no TPM provider"),
        )));
        startup.secrets.borrow_mut().board_key = None;
        startup.aead = false;
        startup.clipboard_listener = false;

        let mut app = WindowsApp::new_with_startup(&mut startup).unwrap();

        assert!(app.device_notification.is_null());
        assert_eq!(app.suspend_notification, 0);
        assert_eq!(app.display_notification, 0);
        assert!(!app.clipboard_listener);
        assert!(!app.com_initialized);
        let log = directory_log_text(&directory);
        assert!(log.contains("the image codec could not start"));
        assert!(log.contains("could not register for device notifications"));
        assert!(log.contains("could not register for sleep notifications"));
        assert!(log.contains("could not register for screen on/off notifications"));
        assert!(log.contains("helper identity: DPAPI fallback (no TPM provider)"));
        assert!(log.contains("no stored board key"));
        assert!(log.contains("this machine has no AES-GCM provider"));
        assert!(log.contains("the clipboard listener could not be registered"));
        assert!(!log.contains("this key could not be written"));

        app.shutdown();
        drop(app);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn scripted_startup_logs_an_existing_dpapi_identity_without_mislabeling_a_fallback() {
        let directory = scripted_directory("existing-dpapi");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(crate::debug_logging::marker(&directory), []).unwrap();
        let mut startup = ScriptedStartup::new(directory.clone());
        startup.secrets.borrow_mut().identity =
            Some(Ok(scripted_identity(true, IdentityBackend::Dpapi, None)));

        let mut app = WindowsApp::new_with_startup(&mut startup).unwrap();

        let log = directory_log_text(&directory);
        assert!(log.contains("helper identity: DPAPI-protected key"));
        assert!(!log.contains("helper identity: DPAPI fallback"));

        app.shutdown();
        drop(app);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn scripted_startup_reports_instance_directory_window_and_identity_failures() {
        let directory = scripted_directory("failures");
        let mut already = ScriptedStartup::new(directory.clone());
        already.instance_result = Ok(false);
        assert_eq!(
            startup_error(WindowsApp::new_with_startup(&mut already)),
            "another helper is already running"
        );
        assert_eq!(already.calls.borrow().as_slice(), ["instance"]);

        let mut failed = ScriptedStartup::new(directory.clone());
        failed.instance_result = Err("named mutex unavailable".to_owned());
        assert_eq!(
            startup_error(WindowsApp::new_with_startup(&mut failed)),
            "named mutex unavailable"
        );
        assert_eq!(failed.calls.borrow().as_slice(), ["instance"]);

        let blocker = scripted_directory("directory-blocker");
        std::fs::write(&blocker, []).unwrap();
        let mut bad_directory = ScriptedStartup::new(blocker.clone());
        assert!(
            startup_error(WindowsApp::new_with_startup(&mut bad_directory))
                .starts_with("could not create")
        );
        assert_eq!(
            bad_directory.calls.borrow().as_slice(),
            ["instance", "com", "directory"]
        );
        std::fs::remove_file(blocker).unwrap();

        let mut bad_window = ScriptedStartup::new(directory.clone());
        bad_window.window_result = Err("window unavailable".to_owned());
        assert_eq!(
            startup_error(WindowsApp::new_with_startup(&mut bad_window)),
            "window unavailable"
        );
        assert_eq!(
            bad_window.calls.borrow().as_slice(),
            ["instance", "com", "directory", "window"]
        );

        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(crate::debug_logging::marker(&directory), []).unwrap();
        let mut bad_identity = ScriptedStartup::new(directory.clone());
        bad_identity.secrets.borrow_mut().identity = Some(Err("random source refused".to_owned()));
        assert_eq!(
            startup_error(WindowsApp::new_with_startup(&mut bad_identity)),
            "could not load or create this helper's key"
        );
        assert!(
            directory_log_text(&directory)
                .contains("could not load or create this helper's key: random source refused")
        );
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn system_startup_adapters_execute_each_native_boundary() {
        let directory = scripted_directory("native-startup");
        let files = directory.join("files");
        std::fs::create_dir_all(&files).unwrap();
        std::fs::create_dir_all(files.join("1-1")).unwrap();
        std::fs::create_dir_all(files.join("2-1")).unwrap();
        std::fs::write(crate::debug_logging::marker(&directory), []).unwrap();
        let log = Arc::new(Mutex::new(DebugLog::start(&directory, true)));
        let defaults = SystemWindowsStartup::default();
        assert!(!defaults.file_root.as_os_str().is_empty());
        let mut startup = SystemWindowsStartup {
            file_root: files.clone(),
            firmware_dialog: Rc::new(FakeFirmwareDialogApi::Select(
                "C:\\firmware.uf2\0".encode_utf16().collect(),
            )),
        };

        drop(startup.instance_lock());

        let _ = startup.initialize_com();
        let application = startup.application_directory();
        assert!(application.ends_with("deskhopplus"));
        let _ = SystemWindowApi.last_error();
        let known_folders = SystemKnownFolderApi;
        let _ = known_folders.environment_value();
        let _ = known_folders.temp_directory();
        let window = startup.create_window().unwrap_or(ptr::null_mut());
        SystemWindowsAppApi.destroy_window(window);
        let _ = startup.taskbar_created();
        drop(startup.start_gdiplus());
        let notifications = startup.register_notifications(ptr::null_mut());
        SystemWindowsAppApi.unregister_device_notification(notifications.device);
        SystemWindowsAppApi.unregister_suspend_notification(notifications.suspend);
        SystemWindowsAppApi.unregister_power_notification(notifications.display);

        let mut secrets = startup.secrets(&directory);
        let identity = secrets.load_identity().unwrap();
        assert_eq!(identity.session.public_key.len(), 64);
        assert!(secrets.load_board_key().is_empty());
        assert!(secrets.save_board_key(&[9; 64]));
        assert_eq!(secrets.load_board_key(), [9; 64]);
        drop(startup.aead());
        let _clipboard = startup.clipboard(ptr::null_mut(), Arc::clone(&log));
        assert!(!startup.register_clipboard_listener(ptr::null_mut()));
        let mut store = startup.file_store(Arc::clone(&log));
        store.collect_garbage();
        assert!(!files.join("1-1").exists());

        let mut autostart = startup.autostart(&directory, Arc::clone(&log));
        autostart.start();
        let mut tray = startup.tray();
        tray.detach();
        let api = startup.windows_api();
        assert_eq!(api.def_window_proc(ptr::null_mut(), WM_APP + 12, 0, 0), 0);
        let mut firmware_picker = startup.choose_firmware();
        assert_eq!(
            firmware_picker(ptr::null_mut()),
            Some(PathBuf::from("C:\\firmware.uf2"))
        );
        let mut invalid_dialog = OPENFILENAMEW::default();
        assert!(!SystemFirmwareDialogApi.choose(&mut invalid_dialog));
        let _ = startup.now_ms();
        let mut callback = log_callback(Arc::clone(&log));
        callback("callback log");

        SystemWindowsAppApi.uninitialize_com();
        let text = directory_log_text(&directory);
        assert!(text.contains("set(s) of files left by a previous run were removed"));
        assert!(text.contains("callback log"));
        std::fs::remove_dir_all(directory).unwrap();
    }
}
