// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

//! Production Windows entry point, hidden window, and message loop.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::iter;
use std::path::PathBuf;
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Devices::HumanInterfaceDevice::GUID_DEVINTERFACE_HID;
use windows_sys::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, S_OK, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Com::{
    CLSCTX, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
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
use crate::cursor::CursorPlacement;
use crate::debug_logging::DebugLog;
use crate::file_store::FileStore;
use crate::fw_push::Phase;
use crate::fw_update::read_firmware_file;
use crate::hid_transport::HidTransport;
use crate::runtime::{HelperRuntime, RuntimeParts, RuntimePlatform};
use crate::secret_store::{RandomSource, SecretStore};
use crate::session::{HelperSession, Identity as SessionIdentity};
use crate::single_instance::{Acquire, SingleInstance};
use crate::tray_model::{TrayCommand, TrayModel};
use crate::windows_adapters::{
    BcryptRandom, CLIPBOARD_READ_DONE_MESSAGE, CngAeadProvider, DpapiProtection, NamedMutexLock,
    WinClipboard, WinHidBackend, WindowsCursorPlatform,
};
use crate::windows_autostart::WinAutostartPlatform;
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
    secrets: SecretStore<DpapiProtection, BcryptRandom>,
    tray: Rc<RefCell<TrayModel>>,
    log: Arc<Mutex<DebugLog>>,
}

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

pub struct WindowsApp {
    window: HWND,
    taskbar_created: u32,
    tray: WinTray,
    _gdiplus: Option<GdiplusSession>,
    tray_model: Rc<RefCell<TrayModel>>,
    runtime: HelperRuntime<WinClipboard, WindowsPlatform>,
    config_http: Option<ConfigHttp>,
    config_jobs: Arc<Mutex<VecDeque<ConfigJob>>>,
    config_replies: HashMap<u32, Reply>,
    config_connected: Arc<AtomicBool>,
    autostart: Autostart<LoggedAutostartPlatform>,
    _single_instance: SingleInstance,
    log: Arc<Mutex<DebugLog>>,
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
    let mut app = match WindowsApp::new() {
        Ok(app) => app,
        Err(_) => return 1,
    };
    APP_POINTER.store(&mut *app as *mut WindowsApp, Ordering::Release);
    app.start();
    let result = app.run_loop();
    APP_POINTER.store(ptr::null_mut(), Ordering::Release);
    app.shutdown();
    result
}

impl WindowsApp {
    fn new() -> Result<Box<Self>, String> {
        let mut single_instance = SingleInstance::new(Box::new(NamedMutexLock::default()));
        match single_instance.acquire() {
            Acquire::Acquired => {}
            Acquire::AlreadyRunning => return Err("another helper is already running".to_owned()),
            Acquire::Failed(detail) => return Err(detail),
        }

        let com = unsafe {
            CoInitializeEx(
                ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as CLSCTX,
            )
        };
        let com_initialized = com >= 0;

        let directory = application_directory();
        std::fs::create_dir_all(&directory)
            .map_err(|error| format!("could not create {}: {error}", directory.display()))?;
        let enabled = crate::debug_logging::is_on(&directory);
        let debug = DebugLog::start(&directory, enabled);
        let log = Arc::new(Mutex::new(debug));

        let window = create_window()?;
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let gdiplus = GdiplusSession::start();
        if gdiplus.is_none() {
            write_log(
                &log,
                "the image codec could not start; images and percent icons will not be drawn",
            );
        }

        let mut filter = DEV_BROADCAST_DEVICEINTERFACE_W {
            dbcc_size: std::mem::size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
            dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE,
            dbcc_classguid: GUID_DEVINTERFACE_HID,
            ..DEV_BROADCAST_DEVICEINTERFACE_W::default()
        };
        let device_notification = unsafe {
            RegisterDeviceNotificationW(
                window,
                (&mut filter as *mut DEV_BROADCAST_DEVICEINTERFACE_W).cast(),
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )
        };
        if device_notification.is_null() {
            write_log(
                &log,
                &format!(
                    "could not register for device notifications (error {})",
                    unsafe { GetLastError() }
                ),
            );
        }
        let suspend_notification =
            unsafe { RegisterSuspendResumeNotification(window, DEVICE_NOTIFY_WINDOW_HANDLE) };
        if suspend_notification == 0 {
            write_log(
                &log,
                &format!(
                    "could not register for sleep notifications (error {})",
                    unsafe { GetLastError() }
                ),
            );
        }
        let display_notification = unsafe {
            RegisterPowerSettingNotification(
                window,
                &GUID_CONSOLE_DISPLAY_STATE,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )
        };
        if display_notification == 0 {
            write_log(
                &log,
                &format!(
                    "could not register for screen on/off notifications (error {})",
                    unsafe { GetLastError() }
                ),
            );
        }

        let mut secrets = SecretStore::new(&directory, DpapiProtection, BcryptRandom);
        let identity = match secrets.load_identity() {
            Ok(identity) => identity,
            Err(_) => {
                write_log(
                    &log,
                    "could not load or create this helper's key; the system RNG refused",
                );
                return Err("could not load or create this helper's key".to_owned());
            }
        };
        write_log(&log, &format!("helper key id: {}", hex(&identity.key_id)));
        if !identity.persisted {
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
        let session_identity = SessionIdentity::from_private_key(
            identity.public_key,
            identity.key_id,
            identity.private_key,
        );
        let entropy = || {
            let mut random = BcryptRandom;
            move |bytes: &mut [u8]| {
                if !random.fill(bytes) {
                    std::process::abort();
                }
            }
        };
        let session = HelperSession::new(session_identity, board_key, entropy());

        let clipboard_service = match CngAeadProvider::new() {
            Some(aead) => {
                ClipService::new(Box::new(aead), entropy(), ClipService::DEFAULT_CAPACITY)
            }
            None => {
                write_log(
                    &log,
                    "this machine has no AES-GCM provider; the clipboard cannot be sealed and so will not be carried",
                );
                ClipService::without_aead(entropy(), ClipService::DEFAULT_CAPACITY)
            }
        };
        let cursor = CursorPlacement::new(Box::new(WindowsCursorPlatform::default()));

        let clipboard_log = Arc::clone(&log);
        let clipboard = WinClipboard::new_with_log(window, move |message| {
            write_log(&clipboard_log, message);
        });
        let clipboard_host = ClipboardHost::new(clipboard);
        let clipboard_listener =
            unsafe { windows_sys::Win32::System::DataExchange::AddClipboardFormatListener(window) }
                != 0;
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

        let file_log = Arc::clone(&log);
        let mut files = FileStore::with_log(FileStore::default_root(), move |message| {
            write_log(&file_log, message);
        });
        files.collect_garbage();

        let now = now_ms();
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

        let autostart_log = Arc::clone(&log);
        let mut autostart = Autostart::new(
            &directory,
            LoggedAutostartPlatform {
                inner: WinAutostartPlatform::default(),
                log: autostart_log,
            },
        );
        autostart.start();

        Ok(Box::new(Self {
            window,
            taskbar_created,
            tray: WinTray::default(),
            _gdiplus: gdiplus,
            tray_model,
            runtime,
            config_http: None,
            config_jobs: Arc::new(Mutex::new(VecDeque::new())),
            config_replies: HashMap::new(),
            config_connected: Arc::new(AtomicBool::new(false)),
            autostart,
            _single_instance: single_instance,
            log,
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
        unsafe {
            SetTimer(self.window, BEAT_TIMER_ID, TICK_MS, None);
        }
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
                .map(|handle| handle as HANDLE)
                .take(64)
                .collect::<Vec<_>>();
            let count = handles.len() as u32;
            let result = unsafe {
                MsgWaitForMultipleObjectsEx(
                    count,
                    if handles.is_empty() {
                        ptr::null()
                    } else {
                        handles.as_ptr()
                    },
                    TICK_MS,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };

            let mut exit = None;
            if result == WAIT_OBJECT_0 + count {
                loop {
                    let mut message = MSG::default();
                    if unsafe { PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_REMOVE) } == 0
                    {
                        break;
                    }
                    if message.message == WM_QUIT {
                        exit = Some(message.wParam as i32);
                        break;
                    }
                    unsafe {
                        TranslateMessage(&message);
                    }
                    self.dispatching = message.message;
                    unsafe {
                        DispatchMessageW(&message);
                    }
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
                .store(self.runtime.session().can_send_bulk(), Ordering::Release);
            if let Some(http) = self.config_http.as_ref()
                && (http.close_asked() || http.idle_for(CONFIG_IDLE_MS))
            {
                if let Some(mut stopped) = self.config_http.take() {
                    stopped.stop();
                }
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
                    self.autostart.record().enabled,
                    self.log.lock().map(|log| log.enabled()).unwrap_or(false),
                ) {
                    self.execute_command(command);
                }
                self.sync_tray();
                0
            }
            WM_CLOSE | WM_ENDSESSION => {
                unsafe {
                    PostQuitMessage(0);
                }
                0
            }
            WM_DESTROY => {
                if window == self.window {
                    self.window = ptr::null_mut();
                }
                unsafe {
                    PostQuitMessage(0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(window, message, parameter, detail) },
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
        let mut http = ConfigHttp::new(
            CONFIG_PAGE,
            CONFIG_PORT,
            move || connected.load(Ordering::Acquire),
            move |message| write_log(&log, message),
            move |request, reply| {
                let queued = enqueue_while_unpoisoned(
                    &jobs,
                    ConfigJob {
                        request,
                        reply: reply.clone(),
                    },
                );
                if !queued {
                    reply.send(config_api_refusal(
                        "the config request queue is unavailable",
                    ));
                    return;
                }
                if unsafe { PostMessageW(window as HWND, CONFIG_JOBS_MESSAGE, 0, 0) } == 0 {
                    // The posted message failing is seen by the waiting HTTP
                    // thread as its normal two-second timeout.
                }
            },
        );
        if !http.start() {
            write_log(
                &self.log,
                "config page: not started; the drive's page is unaffected",
            );
            return;
        }
        self.config_http = Some(http);
    }

    fn open_config_page(&mut self) {
        self.start_config_page();
        let Some(port) = self.config_http.as_ref().map(ConfigHttp::port) else {
            return;
        };
        if port == 0 {
            return;
        }
        let url = wide(&format!("http://127.0.0.1:{port}/"));
        let opened = unsafe {
            ShellExecuteW(
                self.window,
                w!("open"),
                url.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if opened <= 32 {
            write_log(
                &self.log,
                &format!("could not open the config page in a browser; it is at 127.0.0.1:{port}"),
            );
        }
    }

    fn start_firmware_update(&mut self) {
        if !matches!(
            self.runtime.firmware_update().phase(),
            Phase::Idle | Phase::Failed
        ) {
            write_log(&self.log, "firmware: a push is already running");
            return;
        }
        let Some(path) = choose_firmware(self.window) else {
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
                if self.autostart.record().enabled {
                    self.autostart.disable();
                } else {
                    self.autostart.enable();
                }
            }
            TrayCommand::DebugLogging => self.toggle_debug_logging(),
            TrayCommand::ConfigPage => self.open_config_page(),
            TrayCommand::UpdateFirmware => self.start_firmware_update(),
            TrayCommand::Quit => unsafe {
                PostQuitMessage(0);
            },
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
                        unsafe {
                            windows_sys::Win32::System::DataExchange::RemoveClipboardFormatListener(
                                window,
                            );
                        }
                        self.clipboard_listener = false;
                    }
                }
                ShutdownAction::UnregisterNotifications => {
                    if !self.device_notification.is_null() {
                        unsafe {
                            UnregisterDeviceNotification(self.device_notification);
                        }
                        self.device_notification = ptr::null_mut();
                    }
                    if self.suspend_notification != 0 {
                        unsafe {
                            UnregisterSuspendResumeNotification(self.suspend_notification);
                        }
                        self.suspend_notification = 0;
                    }
                    if self.display_notification != 0 {
                        unsafe {
                            UnregisterPowerSettingNotification(self.display_notification);
                        }
                        self.display_notification = 0;
                    }
                }
                ShutdownAction::DetachTray => self.tray.detach(),
                ShutdownAction::DestroyWindow => {
                    if !window.is_null() {
                        unsafe {
                            DestroyWindow(window);
                        }
                        self.window = ptr::null_mut();
                    }
                }
                ShutdownAction::StopTransport => self.runtime.transport_mut().stop(),
                ShutdownAction::StopConfigHttp => {
                    if let Some(mut http) = self.config_http.take() {
                        http.stop();
                    }
                }
                ShutdownAction::UninitializeCom => {
                    if self.com_initialized {
                        unsafe {
                            CoUninitialize();
                        }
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
    if app.is_null() {
        return unsafe { DefWindowProcW(window, message, parameter, detail) };
    }
    let app = unsafe { &mut *app };
    if app.window != window {
        return unsafe { DefWindowProcW(window, message, parameter, detail) };
    }
    app.handle_message(window, message, parameter, detail)
}

fn create_window() -> Result<HWND, String> {
    let module = unsafe { GetModuleHandleW(ptr::null()) };
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: module,
        lpszClassName: WINDOW_CLASS,
        ..WNDCLASSW::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        let error = unsafe { GetLastError() };
        if error != ERROR_CLASS_ALREADY_EXISTS {
            return Err(format!("RegisterClassW failed with Win32 error {error}"));
        }
    }
    let window = unsafe {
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
    };
    if window.is_null() {
        return Err(format!(
            "CreateWindowExW failed with Win32 error {}",
            unsafe { GetLastError() }
        ));
    }
    Ok(window)
}

fn application_directory() -> PathBuf {
    let mut folder: PWSTR = ptr::null_mut();
    let status =
        unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, ptr::null_mut(), &mut folder) };
    if status == S_OK && !folder.is_null() {
        let mut length = 0usize;
        while unsafe { *folder.add(length) } != 0 {
            length += 1;
        }
        let path = PathBuf::from(String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(folder, length)
        }))
        .join("deskhopplus");
        unsafe {
            CoTaskMemFree(folder.cast());
        }
        return path;
    }
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("deskhopplus")
}

fn choose_firmware(window: HWND) -> Option<PathBuf> {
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
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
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
}
