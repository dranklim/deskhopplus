// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

//! Win32 notification-area icon, menu, balloon, and taskbar promotion.

use std::collections::VecDeque;
use std::iter;
use std::ptr;

use windows_sys::Win32::Foundation::{HMODULE, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    GetDC, GetDeviceCaps, HDC, InvalidateRect, LOGPIXELSX, MapWindowPoints, ReleaseDC, UnionRect,
};
use windows_sys::Win32::Graphics::GdiPlus::{
    FillModeAlternate, FontStyleBold, GdipAddPathArc, GdipClosePathFigure,
    GdipCreateBitmapFromScan0, GdipCreateFont, GdipCreateFontFamilyFromName,
    GdipCreateHICONFromBitmap, GdipCreatePath, GdipCreateSolidFill, GdipDeleteBrush,
    GdipDeleteFont, GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath,
    GdipDeleteStringFormat, GdipDisposeImage, GdipDrawString, GdipFillPath,
    GdipGetImageGraphicsContext, GdipGraphicsClear, GdipSetSmoothingMode, GdipSetStringFormatAlign,
    GdipSetStringFormatLineAlign, GdipSetTextRenderingHint, GdipStringFormatGetGenericTypographic,
    GdiplusShutdown, GdiplusStartup, GdiplusStartupInput, GpBitmap, GpBrush, GpFont, GpFontFamily,
    GpGraphics, GpPath, GpSolidFill, GpStringFormat, Ok as GdiplusOk, RectF,
    SmoothingModeAntiAlias, StringAlignmentCenter, TextRenderingHintAntiAlias, UnitPixel,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SZ,
    REG_VALUE_TYPE, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, EnableMenuItem, FindWindowExW,
    GetCursorPos, GetMenuItemCount, GetMenuItemID, GetMenuItemRect, GetWindowThreadProcessId,
    HICON, HMENU, IDI_APPLICATION, IMAGE_ICON, KillTimer, LR_DEFAULTCOLOR, LoadIconW, LoadImageW,
    MENUITEMINFOW, MF_BYCOMMAND, MF_CHECKED, MF_ENABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING,
    MIIM_STRING, MN_GETHMENU, SendMessageW, SetForegroundWindow, SetMenuItemInfoW, SetTimer,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_CONTEXTMENU,
    WM_LBUTTONUP, WM_RBUTTONUP,
};
use windows_sys::core::{PCWSTR, w};

use crate::tray_model::{
    MENU_ID_ABORT_RECEIVE, MENU_ID_ABORT_SEND, MENU_ID_ACCEPT_FILES, MENU_ID_AUTOSTART,
    MENU_ID_CONFIG_PAGE, MENU_ID_DEBUG_LOGGING, MENU_ID_DECLINE_FILES, MENU_ID_PROGRESS,
    MENU_ID_QUIT, MENU_ID_UPDATE_FIRMWARE, PresenceEvent, TrayCommand, TrayMenuRow, TrayView,
};
use crate::words;

pub const TRAY_CALLBACK_MESSAGE: u32 = WM_APP + 1;
pub const TRAY_PROMOTE_TIMER_ID: usize = 2;
pub const MENU_READ_TIMER_ID: usize = 3;

const ICON_ID: u32 = 1;
const ID_PAIRED: usize = 2;
const ID_OFF: usize = 3;
const ID_ATTENTION: usize = 4;

const PROMOTE_ATTEMPTS: usize = 5;
const PROMOTE_RETRY_MS: u32 = 2_000;
const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;
const COLOR_TRANSPARENT: u32 = 0x0000_0000;
const COLOR_TILE: u32 = 0xFF2E_70EB;
const COLOR_TEXT: u32 = 0xFFFF_FFFF;

trait TrayPlatform {
    fn notify_icon(&mut self, action: u32, data: &NOTIFYICONDATAW) -> bool;
    fn icon_size(&mut self) -> i32;
    fn module_handle(&mut self) -> HMODULE;
    fn load_image(&mut self, module: HMODULE, resource: PCWSTR, size: i32) -> HICON;
    fn load_default_icon(&mut self) -> HICON;
    fn destroy_icon(&mut self, icon: HICON);
    fn create_popup_menu(&mut self) -> HMENU;
    fn append_menu(&mut self, menu: HMENU, flags: u32, id: usize, text: &[u16]);
    fn cursor_position(&mut self) -> POINT;
    fn set_foreground(&mut self, window: HWND);
    fn set_timer(&mut self, window: HWND, id: usize, milliseconds: u32);
    fn track_popup_menu(&mut self, menu: HMENU, window: HWND, point: POINT) -> u32;
    fn kill_timer(&mut self, window: HWND, id: usize);
    fn destroy_menu(&mut self, menu: HMENU);
    fn set_menu_text(&mut self, menu: HMENU, id: u32, text: &mut [u16]) -> bool;
    fn enable_menu(&mut self, menu: HMENU, id: u32, enabled: bool);
    fn find_popup(&mut self, after: HWND) -> HWND;
    fn window_thread(&mut self, window: HWND) -> u32;
    fn current_thread(&mut self) -> u32;
    fn window_menu(&mut self, window: HWND) -> HMENU;
    fn menu_item_count(&mut self, menu: HMENU) -> i32;
    fn menu_item_id(&mut self, menu: HMENU, position: i32) -> u32;
    fn menu_item_rect(&mut self, menu: HMENU, position: u32) -> (bool, RECT);
    fn map_window_points(&mut self, target: HWND, points: &mut [POINT; 2]);
    fn invalidate_rect(&mut self, window: HWND, rect: &RECT);
    fn current_executable(&mut self) -> Option<String>;
    fn open_notify_settings(&mut self) -> (u32, HKEY);
    fn enumerate_notify_setting(&mut self, root: HKEY, index: u32, name: &mut [u16]) -> u32;
    fn open_notify_setting(&mut self, root: HKEY, name: &[u16]) -> (u32, HKEY);
    fn query_notify_executable(
        &mut self,
        entry: HKEY,
        stored: &mut [u16],
        kind: &mut REG_VALUE_TYPE,
    ) -> u32;
    fn mark_promoted(&mut self, entry: HKEY) -> u32;
    fn close_registry_key(&mut self, key: HKEY);
    fn percent_icon(&mut self, size: i32, percent: u8) -> Option<HICON>;
}

#[derive(Default)]
struct SystemTrayPlatform;

impl TrayPlatform for SystemTrayPlatform {
    fn notify_icon(&mut self, action: u32, data: &NOTIFYICONDATAW) -> bool {
        unsafe { Shell_NotifyIconW(action, data) != 0 }
    }

    fn icon_size(&mut self) -> i32 {
        small_icon_size()
    }

    fn module_handle(&mut self) -> HMODULE {
        unsafe { GetModuleHandleW(ptr::null()) }
    }

    fn load_image(&mut self, module: HMODULE, resource: PCWSTR, size: i32) -> HICON {
        unsafe { LoadImageW(module, resource, IMAGE_ICON, size, size, LR_DEFAULTCOLOR) as HICON }
    }

    fn load_default_icon(&mut self) -> HICON {
        unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION) }
    }

    fn destroy_icon(&mut self, icon: HICON) {
        unsafe {
            DestroyIcon(icon);
        }
    }

    fn create_popup_menu(&mut self) -> HMENU {
        unsafe { CreatePopupMenu() }
    }

    fn append_menu(&mut self, menu: HMENU, flags: u32, id: usize, text: &[u16]) {
        unsafe {
            AppendMenuW(menu, flags, id, text.as_ptr());
        }
    }

    fn cursor_position(&mut self) -> POINT {
        let mut point = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut point);
        }
        point
    }

    fn set_foreground(&mut self, window: HWND) {
        unsafe {
            SetForegroundWindow(window);
        }
    }

    fn set_timer(&mut self, window: HWND, id: usize, milliseconds: u32) {
        unsafe {
            SetTimer(window, id, milliseconds, None);
        }
    }

    fn track_popup_menu(&mut self, menu: HMENU, window: HWND, point: POINT) -> u32 {
        (unsafe {
            TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                window,
                ptr::null(),
            )
        }) as u32
    }

    fn kill_timer(&mut self, window: HWND, id: usize) {
        unsafe {
            KillTimer(window, id);
        }
    }

    fn destroy_menu(&mut self, menu: HMENU) {
        unsafe {
            DestroyMenu(menu);
        }
    }

    fn set_menu_text(&mut self, menu: HMENU, id: u32, text: &mut [u16]) -> bool {
        let info = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STRING,
            dwTypeData: text.as_mut_ptr(),
            ..MENUITEMINFOW::default()
        };
        unsafe { SetMenuItemInfoW(menu, id, 0, &info) != 0 }
    }

    fn enable_menu(&mut self, menu: HMENU, id: u32, enabled: bool) {
        unsafe {
            EnableMenuItem(
                menu,
                id,
                MF_BYCOMMAND | if enabled { MF_ENABLED } else { MF_GRAYED },
            );
        }
    }

    fn find_popup(&mut self, after: HWND) -> HWND {
        unsafe { FindWindowExW(ptr::null_mut(), after, w!("#32768"), ptr::null()) }
    }

    fn window_thread(&mut self, window: HWND) -> u32 {
        unsafe { GetWindowThreadProcessId(window, ptr::null_mut()) }
    }

    fn current_thread(&mut self) -> u32 {
        unsafe { GetCurrentThreadId() }
    }

    fn window_menu(&mut self, window: HWND) -> HMENU {
        unsafe { SendMessageW(window, MN_GETHMENU, 0, 0) as usize as HMENU }
    }

    fn menu_item_count(&mut self, menu: HMENU) -> i32 {
        unsafe { GetMenuItemCount(menu) }
    }

    fn menu_item_id(&mut self, menu: HMENU, position: i32) -> u32 {
        unsafe { GetMenuItemID(menu, position) }
    }

    fn menu_item_rect(&mut self, menu: HMENU, position: u32) -> (bool, RECT) {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        (
            unsafe { GetMenuItemRect(ptr::null_mut(), menu, position, &mut rect) } != 0,
            rect,
        )
    }

    fn map_window_points(&mut self, target: HWND, points: &mut [POINT; 2]) {
        unsafe {
            MapWindowPoints(ptr::null_mut(), target, points.as_mut_ptr(), 2);
        }
    }

    fn invalidate_rect(&mut self, window: HWND, rect: &RECT) {
        unsafe {
            InvalidateRect(window, rect, 0);
        }
    }

    fn current_executable(&mut self) -> Option<String> {
        std::env::current_exe()
            .ok()
            .map(|path| path.to_string_lossy().into_owned())
    }

    fn open_notify_settings(&mut self) -> (u32, HKEY) {
        let root_name = wide("Control Panel\\NotifyIconSettings");
        let mut root: HKEY = ptr::null_mut();
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                root_name.as_ptr(),
                0,
                KEY_READ,
                &mut root,
            )
        };
        (opened, root)
    }

    fn enumerate_notify_setting(&mut self, root: HKEY, index: u32, name: &mut [u16]) -> u32 {
        let mut length = name.len() as u32;
        unsafe {
            RegEnumKeyExW(
                root,
                index,
                name.as_mut_ptr(),
                &mut length,
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        }
    }

    fn open_notify_setting(&mut self, root: HKEY, name: &[u16]) -> (u32, HKEY) {
        let mut entry: HKEY = ptr::null_mut();
        let opened = unsafe {
            RegOpenKeyExW(
                root,
                name.as_ptr(),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &mut entry,
            )
        };
        (opened, entry)
    }

    fn query_notify_executable(
        &mut self,
        entry: HKEY,
        stored: &mut [u16],
        kind: &mut REG_VALUE_TYPE,
    ) -> u32 {
        let value_name = wide("ExecutablePath");
        let mut bytes = u32::try_from(std::mem::size_of_val(stored)).unwrap_or(u32::MAX);
        unsafe {
            RegQueryValueExW(
                entry,
                value_name.as_ptr(),
                ptr::null(),
                kind,
                stored.as_mut_ptr().cast(),
                &mut bytes,
            )
        }
    }

    fn mark_promoted(&mut self, entry: HKEY) -> u32 {
        let promoted_name = wide("IsPromoted");
        let one = 1u32;
        unsafe {
            RegSetValueExW(
                entry,
                promoted_name.as_ptr(),
                0,
                REG_DWORD,
                (&one as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        }
    }

    fn close_registry_key(&mut self, key: HKEY) {
        unsafe {
            RegCloseKey(key);
        }
    }

    fn percent_icon(&mut self, size: i32, percent: u8) -> Option<HICON> {
        percent_icon_at_size(size, percent)
    }
}

pub struct GdiplusSession {
    token: usize,
    shutdown: bool,
}

impl GdiplusSession {
    pub fn start() -> Option<Self> {
        Self::with_version(1)
    }

    fn with_version(version: u32) -> Option<Self> {
        Self::with_startup(version, |token, input| unsafe {
            GdiplusStartup(token, input, ptr::null_mut())
        })
    }

    fn with_startup(
        version: u32,
        mut startup: impl FnMut(&mut usize, &GdiplusStartupInput) -> i32,
    ) -> Option<Self> {
        let mut token = 0usize;
        let input = GdiplusStartupInput {
            GdiplusVersion: version,
            ..GdiplusStartupInput::default()
        };
        let status = startup(&mut token, &input);
        (status == GdiplusOk && token != 0).then_some(Self {
            token,
            shutdown: true,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            token: 0,
            shutdown: false,
        }
    }
}

impl Drop for GdiplusSession {
    fn drop(&mut self) {
        if self.shutdown {
            unsafe {
                GdiplusShutdown(self.token);
            }
        }
    }
}

pub struct WinTray {
    platform: Box<dyn TrayPlatform>,
    window: HWND,
    icon_shown: bool,
    view: Option<TrayView>,
    looks: [Option<HICON>; 3],
    digit_icon: Option<HICON>,
    digit_percent: Option<u8>,
    promoted: bool,
    promote_attempts: usize,
    open_menu: Option<usize>,
    menu_has_progress: bool,
    shown_percent: Option<i32>,
    shown_total: u64,
    messages: VecDeque<String>,
}

impl Default for WinTray {
    fn default() -> Self {
        Self::with_platform(SystemTrayPlatform)
    }
}

impl WinTray {
    fn with_platform(platform: impl TrayPlatform + 'static) -> Self {
        Self {
            platform: Box::new(platform),
            window: ptr::null_mut(),
            icon_shown: false,
            view: None,
            looks: [None, None, None],
            digit_icon: None,
            digit_percent: None,
            promoted: false,
            promote_attempts: 0,
            open_menu: None,
            menu_has_progress: false,
            shown_percent: None,
            shown_total: 0,
            messages: VecDeque::new(),
        }
    }

    pub fn attach(&mut self, window: HWND) {
        self.window = window;
        self.add_icon();
        if let Some(view) = self.view.clone() {
            self.update(&view);
        }
    }

    pub fn detach(&mut self) {
        self.remove_icon();
        self.destroy_digit_icon();
        if !self.window.is_null() {
            self.platform.kill_timer(self.window, TRAY_PROMOTE_TIMER_ID);
        }
        self.window = ptr::null_mut();
        self.open_menu = None;
        self.menu_has_progress = false;
    }

    pub fn sync(&mut self, view: &TrayView, events: &[PresenceEvent]) {
        let changed = self.view.as_ref() != Some(view);
        if changed {
            self.view = Some(view.clone());
            self.update(view);
            self.refresh_open_menu(view);
        }
        for event in events {
            let PresenceEvent::Balloon { message, warning } = event;
            self.balloon(message, *warning);
        }
    }

    pub fn on_timer(&mut self) {
        self.promote();
    }

    pub fn on_callback(
        &mut self,
        parameter: LPARAM,
        autostart_enabled: bool,
        debug_logging_enabled: bool,
    ) -> Option<TrayCommand> {
        let event = parameter as u32 & 0xffff;
        if event == NIN_BALLOONUSERCLICK {
            return self
                .view
                .as_ref()
                .and_then(|view| view.question.as_ref())
                .map(|_| TrayCommand::AcceptFiles);
        }
        if matches!(event, WM_RBUTTONUP | WM_LBUTTONUP | WM_CONTEXTMENU) {
            return self.show_menu(autostart_enabled, debug_logging_enabled);
        }
        None
    }

    pub fn take_messages(&mut self) -> Vec<String> {
        self.messages.drain(..).collect()
    }

    fn add_icon(&mut self) {
        if self.icon_shown || self.window.is_null() {
            return;
        }
        let look = self
            .view
            .as_ref()
            .map_or(words::Look::Off, |view| view.look);
        let mut data = icon_data(self.window);
        data.uFlags = NIF_ICON | NIF_MESSAGE;
        data.uCallbackMessage = TRAY_CALLBACK_MESSAGE;
        data.hIcon = self.icon_for(look);
        self.icon_shown = self.platform.notify_icon(NIM_ADD, &data);
        if self.icon_shown {
            self.messages
                .push_back("tray icon registered with the Windows shell".to_owned());
            if !self.promoted {
                self.promote();
            }
        } else {
            self.messages
                .push_back("the Windows shell refused the tray icon".to_owned());
        }
    }

    fn remove_icon(&mut self) {
        if !self.icon_shown {
            return;
        }
        if !self.window.is_null() {
            let data = icon_data(self.window);
            self.platform.notify_icon(NIM_DELETE, &data);
        }
        self.icon_shown = false;
    }

    fn update(&mut self, view: &TrayView) {
        if !self.icon_shown || self.window.is_null() {
            return;
        }
        let desired_digit = view.progress_percent.filter(|_| view.question.is_none());
        if desired_digit != self.digit_percent {
            self.destroy_digit_icon();
            self.digit_icon = desired_digit.and_then(|percent| {
                let size = self.platform.icon_size().max(16);
                self.platform.percent_icon(size, percent)
            });
            self.digit_percent = desired_digit;
        }
        let icon = if desired_digit.is_some() {
            self.digit_icon.unwrap_or_else(|| self.icon_for(view.look))
        } else {
            self.icon_for(view.look)
        };
        let wide = wide(&view.tooltip);
        let mut data = icon_data(self.window);
        data.uFlags = NIF_ICON | NIF_TIP;
        data.hIcon = icon;
        copy_into(&mut data.szTip, &wide);
        self.platform.notify_icon(NIM_MODIFY, &data);
    }

    fn balloon(&mut self, message: &str, warning: bool) {
        if !self.icon_shown || self.window.is_null() {
            return;
        }
        let mut data = icon_data(self.window);
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
        copy_into(&mut data.szInfoTitle, &wide("DeskHopPlus"));
        copy_into(&mut data.szInfo, &wide(message));
        self.platform.notify_icon(NIM_MODIFY, &data);
    }

    fn icon_for(&mut self, look: words::Look) -> HICON {
        let index = match look {
            words::Look::Paired => 0,
            words::Look::Off => 1,
            words::Look::Attention => 2,
        };
        let resource = [ID_PAIRED, ID_OFF, ID_ATTENTION][index] as PCWSTR;
        if self.looks[index].is_none() {
            let size = self.platform.icon_size();
            let module = self.platform.module_handle();
            let mut loaded = self.platform.load_image(module, resource, size);
            if loaded.is_null() {
                loaded = self.platform.load_default_icon();
            }
            self.looks[index] = (!loaded.is_null()).then_some(loaded);
        }
        self.looks[index].unwrap_or(ptr::null_mut())
    }

    fn show_menu(
        &mut self,
        autostart_enabled: bool,
        debug_logging_enabled: bool,
    ) -> Option<TrayCommand> {
        let view = self.view.as_ref()?;
        if self.window.is_null() {
            return None;
        }
        let menu = self.platform.create_popup_menu();
        if menu.is_null() {
            return None;
        }
        for row in &view.menu {
            match row {
                TrayMenuRow::Separator => {
                    self.platform.append_menu(menu, MF_SEPARATOR, 0, &[]);
                }
                TrayMenuRow::Info { id, label } => {
                    let text = wide(label);
                    self.platform
                        .append_menu(menu, MF_STRING | MF_GRAYED, *id as usize, &text);
                }
                TrayMenuRow::Command {
                    command,
                    label,
                    enabled,
                    checked,
                } => {
                    let checked = match command {
                        TrayCommand::Autostart => autostart_enabled,
                        TrayCommand::DebugLogging => debug_logging_enabled,
                        _ => checked.unwrap_or(false),
                    };
                    let flags = MF_STRING
                        | if *enabled { MF_ENABLED } else { MF_GRAYED }
                        | if checked { MF_CHECKED } else { 0 };
                    let text = wide(label);
                    self.platform
                        .append_menu(menu, flags, command_id(*command) as usize, &text);
                }
            }
        }

        let point = self.platform.cursor_position();
        self.platform.set_foreground(self.window);
        self.platform.set_timer(self.window, MENU_READ_TIMER_ID, 10);
        self.open_menu = Some(menu as usize);
        self.menu_has_progress = view.progress_percent.is_some();
        self.shown_percent = view.progress_percent.map(i32::from);
        self.shown_total = 0;
        let chosen = self.platform.track_popup_menu(menu, self.window, point);
        self.platform.kill_timer(self.window, MENU_READ_TIMER_ID);
        self.platform.destroy_menu(menu);
        self.open_menu = None;
        self.menu_has_progress = false;
        command_from_id(chosen)
    }

    fn refresh_open_menu(&mut self, view: &TrayView) {
        let Some(menu) = self.open_menu else {
            return;
        };
        if !self.menu_has_progress {
            return;
        }
        let percent = view.progress_percent.map(i32::from);
        if percent == self.shown_percent && view.progress_total == self.shown_total {
            return;
        }
        let (row, enabled) = if view.progress_total > 0 {
            (
                words::progress_row(view.progress_received, view.progress_total),
                true,
            )
        } else {
            ("No longer receiving".to_owned(), false)
        };
        let mut text = wide(&row);
        let menu = menu as _;
        if !self
            .platform
            .set_menu_text(menu, MENU_ID_PROGRESS, &mut text)
        {
            return;
        }
        self.platform
            .enable_menu(menu, MENU_ID_ABORT_RECEIVE, enabled);
        self.shown_percent = percent;
        self.shown_total = view.progress_total;
        self.invalidate_progress_rows(menu);
    }

    fn invalidate_progress_rows(&mut self, menu: HMENU) {
        let mut popup = self.platform.find_popup(ptr::null_mut());
        while !popup.is_null() {
            let same_thread = self.platform.window_thread(popup) == self.platform.current_thread();
            if same_thread && std::ptr::eq(self.platform.window_menu(popup), menu) {
                let position = (0..self.platform.menu_item_count(menu))
                    .find(|position| {
                        self.platform.menu_item_id(menu, *position) == MENU_ID_PROGRESS
                    })
                    .map(|position| position as u32);
                if let Some(position) = position {
                    let (found, mut rows) = self.platform.menu_item_rect(menu, position);
                    if found {
                        let (has_next, next) = self.platform.menu_item_rect(menu, position + 1);
                        if has_next {
                            let below = next;
                            unsafe {
                                UnionRect(&mut rows, &rows, &below);
                            }
                        }
                        let mut points = [
                            POINT {
                                x: rows.left,
                                y: rows.top,
                            },
                            POINT {
                                x: rows.right,
                                y: rows.bottom,
                            },
                        ];
                        self.platform.map_window_points(popup, &mut points);
                        rows = RECT {
                            left: points[0].x,
                            top: points[0].y,
                            right: points[1].x,
                            bottom: points[1].y,
                        };
                        self.platform.invalidate_rect(popup, &rows);
                    }
                }
                break;
            }
            popup = self.platform.find_popup(popup);
        }
    }

    fn promote(&mut self) {
        if self.window.is_null() {
            return;
        }
        self.promote_attempts += 1;
        self.platform.kill_timer(self.window, TRAY_PROMOTE_TIMER_ID);
        let Some(executable) = self.platform.current_executable() else {
            return;
        };
        let (opened, root) = self.platform.open_notify_settings();
        if opened == 0 {
            let mut index = 0u32;
            while !self.promoted {
                let mut name = [0u16; 256];
                let enumerated = self
                    .platform
                    .enumerate_notify_setting(root, index, &mut name);
                if enumerated != 0 {
                    break;
                }
                index += 1;
                let (opened, entry) = self.platform.open_notify_setting(root, &name);
                if opened != 0 {
                    continue;
                }
                let mut stored = [0u16; 260];
                let mut kind: REG_VALUE_TYPE = 0;
                let read = self
                    .platform
                    .query_notify_executable(entry, &mut stored, &mut kind);
                if read == 0 && kind == REG_SZ {
                    let length = stored
                        .iter()
                        .position(|character| *character == 0)
                        .unwrap_or(stored.len());
                    let stored = String::from_utf16_lossy(&stored[..length]);
                    if stored.eq_ignore_ascii_case(&executable) {
                        self.promoted = self.platform.mark_promoted(entry) == 0;
                    }
                }
                self.platform.close_registry_key(entry);
            }
            self.platform.close_registry_key(root);
        }

        if self.promoted {
            self.messages
                .push_back("tray icon promoted to the taskbar".to_owned());
        } else if self.promote_attempts < PROMOTE_ATTEMPTS {
            self.platform
                .set_timer(self.window, TRAY_PROMOTE_TIMER_ID, PROMOTE_RETRY_MS);
        } else {
            self.messages.push_back(
                "could not promote the tray icon to the taskbar; it may sit in the overflow until it is turned on in Settings (see the README)"
                    .to_owned(),
            );
        }
    }

    fn destroy_digit_icon(&mut self) {
        if let Some(icon) = self.digit_icon.take() {
            self.platform.destroy_icon(icon);
        }
    }
}

impl Drop for WinTray {
    fn drop(&mut self) {
        self.detach();
        for icon in self.looks.iter_mut().filter_map(Option::take) {
            self.platform.destroy_icon(icon);
        }
    }
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ICON_ID,
        ..NOTIFYICONDATAW::default()
    }
}

fn command_id(command: TrayCommand) -> u32 {
    match command {
        TrayCommand::Autostart => MENU_ID_AUTOSTART,
        TrayCommand::DebugLogging => MENU_ID_DEBUG_LOGGING,
        TrayCommand::ConfigPage => MENU_ID_CONFIG_PAGE,
        TrayCommand::UpdateFirmware => MENU_ID_UPDATE_FIRMWARE,
        TrayCommand::Quit => MENU_ID_QUIT,
        TrayCommand::AcceptFiles => MENU_ID_ACCEPT_FILES,
        TrayCommand::DeclineFiles => MENU_ID_DECLINE_FILES,
        TrayCommand::AbortReceive => MENU_ID_ABORT_RECEIVE,
        TrayCommand::AbortSend => MENU_ID_ABORT_SEND,
    }
}

fn command_from_id(id: u32) -> Option<TrayCommand> {
    Some(match id {
        MENU_ID_AUTOSTART => TrayCommand::Autostart,
        MENU_ID_DEBUG_LOGGING => TrayCommand::DebugLogging,
        MENU_ID_CONFIG_PAGE => TrayCommand::ConfigPage,
        MENU_ID_UPDATE_FIRMWARE => TrayCommand::UpdateFirmware,
        MENU_ID_QUIT => TrayCommand::Quit,
        MENU_ID_ACCEPT_FILES => TrayCommand::AcceptFiles,
        MENU_ID_DECLINE_FILES => TrayCommand::DeclineFiles,
        MENU_ID_ABORT_RECEIVE => TrayCommand::AbortReceive,
        MENU_ID_ABORT_SEND => TrayCommand::AbortSend,
        _ => return None,
    })
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(iter::once(0)).collect()
}

fn copy_into(field: &mut [u16], text: &[u16]) {
    let take = text
        .len()
        .saturating_sub(1)
        .min(field.len().saturating_sub(1));
    field.fill(0);
    field[..take].copy_from_slice(&text[..take]);
}

trait DisplayMetricsApi {
    fn get_dc(&mut self) -> HDC;
    fn device_caps(&mut self, dc: HDC) -> i32;
    fn release_dc(&mut self, dc: HDC);
}

struct SystemDisplayMetricsApi;

impl DisplayMetricsApi for SystemDisplayMetricsApi {
    fn get_dc(&mut self) -> HDC {
        unsafe { GetDC(ptr::null_mut()) }
    }

    fn device_caps(&mut self, dc: HDC) -> i32 {
        unsafe { GetDeviceCaps(dc, LOGPIXELSX as i32) }
    }

    fn release_dc(&mut self, dc: HDC) {
        unsafe {
            ReleaseDC(ptr::null_mut(), dc);
        }
    }
}

fn small_icon_size_with(api: &mut impl DisplayMetricsApi) -> i32 {
    let dc = api.get_dc();
    let dpi = if dc.is_null() {
        96
    } else {
        api.device_caps(dc)
    };
    if !dc.is_null() {
        api.release_dc(dc);
    }
    ((16i32 * dpi.max(1)) + 48) / 96
}

fn small_icon_size() -> i32 {
    small_icon_size_with(&mut SystemDisplayMetricsApi)
}

trait PercentIconApi {
    fn create_bitmap(
        &mut self,
        width: i32,
        height: i32,
        stride: i32,
        format: i32,
        bitmap: &mut *mut GpBitmap,
    ) -> i32;
    fn image_graphics(&mut self, image: *mut GpBitmap, graphics: &mut *mut GpGraphics) -> i32;
    fn graphics_clear(&mut self, graphics: *mut GpGraphics, color: u32) -> i32;
    fn smoothing_mode(&mut self, graphics: *mut GpGraphics, mode: i32) -> i32;
    fn text_rendering_hint(&mut self, graphics: *mut GpGraphics, hint: i32) -> i32;
    fn create_path(&mut self, fill_mode: i32, path: &mut *mut GpPath) -> i32;
    fn add_path_arc(&mut self, path: *mut GpPath, bounds: RectF, start: f32, sweep: f32) -> i32;
    fn close_path_figure(&mut self, path: *mut GpPath) -> i32;
    fn create_solid_fill(&mut self, color: u32, brush: &mut *mut GpSolidFill) -> i32;
    fn fill_path(
        &mut self,
        graphics: *mut GpGraphics,
        brush: *mut GpBrush,
        path: *mut GpPath,
    ) -> i32;
    fn create_font_family(&mut self, family: PCWSTR, output: &mut *mut GpFontFamily) -> i32;
    fn create_font(
        &mut self,
        family: *const GpFontFamily,
        size: f32,
        style: i32,
        unit: i32,
        font: &mut *mut GpFont,
    ) -> i32;
    fn generic_typographic(&mut self, format: &mut *mut GpStringFormat) -> i32;
    fn set_format_align(&mut self, format: *mut GpStringFormat, align: i32) -> i32;
    fn set_format_line_align(&mut self, format: *mut GpStringFormat, align: i32) -> i32;
    fn draw_string(
        &mut self,
        graphics: *mut GpGraphics,
        text: PCWSTR,
        font: *const GpFont,
        layout: &RectF,
        format: *const GpStringFormat,
        brush: *const GpBrush,
    ) -> i32;
    fn create_hicon(&mut self, bitmap: *mut GpBitmap, icon: &mut HICON) -> i32;
}

struct SystemPercentIconApi;

impl PercentIconApi for SystemPercentIconApi {
    fn create_bitmap(
        &mut self,
        width: i32,
        height: i32,
        stride: i32,
        format: i32,
        bitmap: &mut *mut GpBitmap,
    ) -> i32 {
        unsafe { GdipCreateBitmapFromScan0(width, height, stride, format, ptr::null(), bitmap) }
    }

    fn image_graphics(&mut self, image: *mut GpBitmap, graphics: &mut *mut GpGraphics) -> i32 {
        unsafe { GdipGetImageGraphicsContext(image.cast(), graphics) }
    }

    fn graphics_clear(&mut self, graphics: *mut GpGraphics, color: u32) -> i32 {
        unsafe { GdipGraphicsClear(graphics, color) }
    }

    fn smoothing_mode(&mut self, graphics: *mut GpGraphics, mode: i32) -> i32 {
        unsafe { GdipSetSmoothingMode(graphics, mode) }
    }

    fn text_rendering_hint(&mut self, graphics: *mut GpGraphics, hint: i32) -> i32 {
        unsafe { GdipSetTextRenderingHint(graphics, hint) }
    }

    fn create_path(&mut self, fill_mode: i32, path: &mut *mut GpPath) -> i32 {
        unsafe { GdipCreatePath(fill_mode, path) }
    }

    fn add_path_arc(&mut self, path: *mut GpPath, bounds: RectF, start: f32, sweep: f32) -> i32 {
        unsafe {
            GdipAddPathArc(
                path,
                bounds.X,
                bounds.Y,
                bounds.Width,
                bounds.Height,
                start,
                sweep,
            )
        }
    }

    fn close_path_figure(&mut self, path: *mut GpPath) -> i32 {
        unsafe { GdipClosePathFigure(path) }
    }

    fn create_solid_fill(&mut self, color: u32, brush: &mut *mut GpSolidFill) -> i32 {
        unsafe { GdipCreateSolidFill(color, brush) }
    }

    fn fill_path(
        &mut self,
        graphics: *mut GpGraphics,
        brush: *mut GpBrush,
        path: *mut GpPath,
    ) -> i32 {
        unsafe { GdipFillPath(graphics, brush, path) }
    }

    fn create_font_family(&mut self, family: PCWSTR, output: &mut *mut GpFontFamily) -> i32 {
        unsafe { GdipCreateFontFamilyFromName(family, ptr::null_mut(), output) }
    }

    fn create_font(
        &mut self,
        family: *const GpFontFamily,
        size: f32,
        style: i32,
        unit: i32,
        font: &mut *mut GpFont,
    ) -> i32 {
        unsafe { GdipCreateFont(family, size, style, unit, font) }
    }

    fn generic_typographic(&mut self, format: &mut *mut GpStringFormat) -> i32 {
        unsafe { GdipStringFormatGetGenericTypographic(format) }
    }

    fn set_format_align(&mut self, format: *mut GpStringFormat, align: i32) -> i32 {
        unsafe { GdipSetStringFormatAlign(format, align) }
    }

    fn set_format_line_align(&mut self, format: *mut GpStringFormat, align: i32) -> i32 {
        unsafe { GdipSetStringFormatLineAlign(format, align) }
    }

    fn draw_string(
        &mut self,
        graphics: *mut GpGraphics,
        text: PCWSTR,
        font: *const GpFont,
        layout: &RectF,
        format: *const GpStringFormat,
        brush: *const GpBrush,
    ) -> i32 {
        unsafe { GdipDrawString(graphics, text, -1, font, layout, format, brush) }
    }

    fn create_hicon(&mut self, bitmap: *mut GpBitmap, icon: &mut HICON) -> i32 {
        unsafe { GdipCreateHICONFromBitmap(bitmap, icon) }
    }
}

fn percent_icon_with(api: &mut impl PercentIconApi, size: i32, percent: u8) -> Option<HICON> {
    let mut objects = PercentIconObjects::default();
    if api.create_bitmap(
        size,
        size,
        size.checked_mul(4)?,
        PIXEL_FORMAT_32BPP_ARGB,
        &mut objects.bitmap,
    ) != GdiplusOk
    {
        return None;
    }
    if api.image_graphics(objects.bitmap, &mut objects.graphics) != GdiplusOk {
        return None;
    }
    if api.graphics_clear(objects.graphics, COLOR_TRANSPARENT) != GdiplusOk
        || api.smoothing_mode(objects.graphics, SmoothingModeAntiAlias) != GdiplusOk
        || api.text_rendering_hint(objects.graphics, TextRenderingHintAntiAlias) != GdiplusOk
    {
        return None;
    }

    let extent = size as f32;
    let corner = extent * 0.44;
    let edge = extent - corner;
    let top_left = RectF {
        X: 0.0,
        Y: 0.0,
        Width: corner,
        Height: corner,
    };
    let top_right = RectF {
        X: edge,
        Y: 0.0,
        Width: corner,
        Height: corner,
    };
    let bottom_right = RectF {
        X: edge,
        Y: edge,
        Width: corner,
        Height: corner,
    };
    let bottom_left = RectF {
        X: 0.0,
        Y: edge,
        Width: corner,
        Height: corner,
    };
    if api.create_path(FillModeAlternate, &mut objects.path) != GdiplusOk
        || api.add_path_arc(objects.path, top_left, 180.0, 90.0) != GdiplusOk
        || api.add_path_arc(objects.path, top_right, 270.0, 90.0) != GdiplusOk
        || api.add_path_arc(objects.path, bottom_right, 0.0, 90.0) != GdiplusOk
        || api.add_path_arc(objects.path, bottom_left, 90.0, 90.0) != GdiplusOk
        || api.close_path_figure(objects.path) != GdiplusOk
        || api.create_solid_fill(COLOR_TILE, &mut objects.tile) != GdiplusOk
        || api.fill_path(
            objects.graphics,
            objects.tile.cast::<GpBrush>(),
            objects.path,
        ) != GdiplusOk
    {
        return None;
    }

    let family = wide("Segoe UI");
    if api.create_font_family(family.as_ptr(), &mut objects.family) != GdiplusOk
        || api.create_font(
            objects.family,
            extent * 0.65,
            FontStyleBold,
            UnitPixel,
            &mut objects.font,
        ) != GdiplusOk
        || api.create_solid_fill(COLOR_TEXT, &mut objects.text) != GdiplusOk
    {
        return None;
    }
    if api.generic_typographic(&mut objects.format) != GdiplusOk
        || api.set_format_align(objects.format, StringAlignmentCenter) != GdiplusOk
        || api.set_format_line_align(objects.format, StringAlignmentCenter) != GdiplusOk
    {
        return None;
    }

    let text = wide(&percent.min(99).to_string());
    let layout = RectF {
        X: 0.0,
        Y: 0.0,
        Width: extent,
        Height: extent,
    };
    if api.draw_string(
        objects.graphics,
        text.as_ptr(),
        objects.font,
        &layout,
        objects.format,
        objects.text.cast::<GpBrush>(),
    ) != GdiplusOk
        || api.create_hicon(objects.bitmap, &mut objects.icon) != GdiplusOk
    {
        return None;
    }
    (!objects.icon.is_null()).then_some(objects.icon)
}

fn percent_icon_at_size(size: i32, percent: u8) -> Option<HICON> {
    percent_icon_with(&mut SystemPercentIconApi, size, percent)
}

#[derive(Default)]
struct PercentIconObjects {
    bitmap: *mut GpBitmap,
    graphics: *mut GpGraphics,
    path: *mut GpPath,
    tile: *mut GpSolidFill,
    family: *mut GpFontFamily,
    font: *mut GpFont,
    format: *mut GpStringFormat,
    text: *mut GpSolidFill,
    icon: HICON,
}

impl Drop for PercentIconObjects {
    fn drop(&mut self) {
        unsafe {
            if !self.format.is_null() {
                GdipDeleteStringFormat(self.format);
            }
            if !self.text.is_null() {
                GdipDeleteBrush(self.text.cast());
            }
            if !self.font.is_null() {
                GdipDeleteFont(self.font);
            }
            if !self.family.is_null() {
                GdipDeleteFontFamily(self.family);
            }
            if !self.tile.is_null() {
                GdipDeleteBrush(self.tile.cast());
            }
            if !self.path.is_null() {
                GdipDeletePath(self.path);
            }
            if !self.graphics.is_null() {
                GdipDeleteGraphics(self.graphics);
            }
            if !self.bitmap.is_null() {
                GdipDisposeImage(self.bitmap.cast());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{HashMap, VecDeque};
    use std::rc::Rc;

    use super::*;
    use crate::clip::{FileEntry, FileOffer};
    use windows_sys::Win32::Graphics::GdiPlus::{GdipBitmapGetPixel, GdipCreateBitmapFromHICON};

    const WINDOW: HWND = 0x100 as HWND;
    const OTHER_WINDOW: HWND = 0x101 as HWND;
    const MODULE: HMODULE = 0x200 as HMODULE;
    const ICON: HICON = 0x300 as HICON;
    const FALLBACK_ICON: HICON = 0x301 as HICON;
    const PERCENT_ICON: HICON = 0x302 as HICON;
    const MENU: HMENU = 0x400 as HMENU;
    const ROOT_KEY: HKEY = 0x500 as HKEY;
    const ENTRY_KEY: HKEY = 0x501 as HKEY;
    const DC: HDC = 0x600 as HDC;

    #[derive(Clone, Debug, Eq, PartialEq)]
    struct Notification {
        action: u32,
        flags: u32,
        callback: u32,
        icon: usize,
        tip: String,
        info_title: String,
        info: String,
        info_flags: u32,
    }

    #[derive(Default)]
    struct FakeState {
        notify_result: bool,
        notifications: Vec<Notification>,
        icon_size: i32,
        module: usize,
        loads: VecDeque<usize>,
        default_icons: VecDeque<usize>,
        destroyed_icons: Vec<usize>,
        menu: usize,
        appended: Vec<(u32, usize, String)>,
        cursor: POINT,
        foreground: Vec<usize>,
        timers: Vec<(usize, usize, u32)>,
        track_result: u32,
        tracked: Vec<(usize, usize, i32, i32)>,
        killed_timers: Vec<(usize, usize)>,
        destroyed_menus: Vec<usize>,
        set_menu_result: bool,
        menu_texts: Vec<(usize, u32, String)>,
        enabled_menus: Vec<(usize, u32, bool)>,
        popup_sequence: Vec<usize>,
        popup_index: usize,
        current_thread: u32,
        popup_threads: HashMap<usize, u32>,
        popup_menus: HashMap<usize, usize>,
        menu_count: i32,
        menu_ids: Vec<u32>,
        menu_rects: VecDeque<(bool, RECT)>,
        mapped: Vec<(usize, [POINT; 2])>,
        invalidated: Vec<(usize, RECT)>,
        executable: Option<String>,
        root_result: (u32, usize),
        notify_names: Vec<String>,
        entry_results: VecDeque<(u32, usize)>,
        query_results: VecDeque<(u32, REG_VALUE_TYPE, Option<String>, bool)>,
        mark_result: u32,
        mark_calls: usize,
        closed_keys: Vec<usize>,
        percent_icons: VecDeque<Option<usize>>,
        percent_calls: Vec<(i32, u8)>,
    }

    #[derive(Clone)]
    struct FakePlatform {
        state: Rc<RefCell<FakeState>>,
    }

    impl FakePlatform {
        fn make(mut configure: impl FnMut(&mut FakeState)) -> (WinTray, Rc<RefCell<FakeState>>) {
            let mut state = FakeState {
                icon_size: 16,
                module: MODULE as usize,
                menu: MENU as usize,
                set_menu_result: true,
                menu_count: 2,
                menu_ids: vec![MENU_ID_PROGRESS, MENU_ID_ABORT_RECEIVE],
                root_result: (5, 0),
                ..FakeState::default()
            };
            configure(&mut state);
            let shared = Rc::new(RefCell::new(state));
            (
                WinTray::with_platform(Self {
                    state: Rc::clone(&shared),
                }),
                shared,
            )
        }
    }

    fn text_from_wide(field: &[u16]) -> String {
        String::from_utf16_lossy(
            &field
                .iter()
                .copied()
                .take_while(|character| *character != 0)
                .collect::<Vec<_>>(),
        )
    }

    impl TrayPlatform for FakePlatform {
        fn notify_icon(&mut self, action: u32, data: &NOTIFYICONDATAW) -> bool {
            self.state.borrow_mut().notifications.push(Notification {
                action,
                flags: data.uFlags,
                callback: data.uCallbackMessage,
                icon: data.hIcon as usize,
                tip: text_from_wide(&data.szTip),
                info_title: text_from_wide(&data.szInfoTitle),
                info: text_from_wide(&data.szInfo),
                info_flags: data.dwInfoFlags,
            });
            self.state.borrow().notify_result
        }

        fn icon_size(&mut self) -> i32 {
            self.state.borrow().icon_size
        }

        fn module_handle(&mut self) -> HMODULE {
            self.state.borrow().module as HMODULE
        }

        fn load_image(&mut self, _module: HMODULE, _resource: PCWSTR, _size: i32) -> HICON {
            self.state
                .borrow_mut()
                .loads
                .pop_front()
                .unwrap_or_default() as HICON
        }

        fn load_default_icon(&mut self) -> HICON {
            self.state
                .borrow_mut()
                .default_icons
                .pop_front()
                .unwrap_or_default() as HICON
        }

        fn destroy_icon(&mut self, icon: HICON) {
            self.state.borrow_mut().destroyed_icons.push(icon as usize);
        }

        fn create_popup_menu(&mut self) -> HMENU {
            self.state.borrow().menu as HMENU
        }

        fn append_menu(&mut self, _menu: HMENU, flags: u32, id: usize, text: &[u16]) {
            self.state
                .borrow_mut()
                .appended
                .push((flags, id, text_from_wide(text)));
        }

        fn cursor_position(&mut self) -> POINT {
            self.state.borrow().cursor
        }

        fn set_foreground(&mut self, window: HWND) {
            self.state.borrow_mut().foreground.push(window as usize);
        }

        fn set_timer(&mut self, window: HWND, id: usize, milliseconds: u32) {
            self.state
                .borrow_mut()
                .timers
                .push((window as usize, id, milliseconds));
        }

        fn track_popup_menu(&mut self, menu: HMENU, window: HWND, point: POINT) -> u32 {
            self.state.borrow_mut().tracked.push((
                menu as usize,
                window as usize,
                point.x,
                point.y,
            ));
            self.state.borrow().track_result
        }

        fn kill_timer(&mut self, window: HWND, id: usize) {
            self.state
                .borrow_mut()
                .killed_timers
                .push((window as usize, id));
        }

        fn destroy_menu(&mut self, menu: HMENU) {
            self.state.borrow_mut().destroyed_menus.push(menu as usize);
        }

        fn set_menu_text(&mut self, menu: HMENU, id: u32, text: &mut [u16]) -> bool {
            self.state
                .borrow_mut()
                .menu_texts
                .push((menu as usize, id, text_from_wide(text)));
            self.state.borrow().set_menu_result
        }

        fn enable_menu(&mut self, menu: HMENU, id: u32, enabled: bool) {
            self.state
                .borrow_mut()
                .enabled_menus
                .push((menu as usize, id, enabled));
        }

        fn find_popup(&mut self, _after: HWND) -> HWND {
            let mut state = self.state.borrow_mut();
            let popup = state
                .popup_sequence
                .get(state.popup_index)
                .copied()
                .unwrap_or_default();
            state.popup_index += 1;
            popup as HWND
        }

        fn window_thread(&mut self, window: HWND) -> u32 {
            self.state
                .borrow()
                .popup_threads
                .get(&(window as usize))
                .copied()
                .unwrap_or_default()
        }

        fn current_thread(&mut self) -> u32 {
            self.state.borrow().current_thread
        }

        fn window_menu(&mut self, window: HWND) -> HMENU {
            self.state
                .borrow()
                .popup_menus
                .get(&(window as usize))
                .copied()
                .unwrap_or_default() as HMENU
        }

        fn menu_item_count(&mut self, _menu: HMENU) -> i32 {
            self.state.borrow().menu_count
        }

        fn menu_item_id(&mut self, _menu: HMENU, position: i32) -> u32 {
            self.state
                .borrow()
                .menu_ids
                .get(position as usize)
                .copied()
                .unwrap_or(u32::MAX)
        }

        fn menu_item_rect(&mut self, _menu: HMENU, _position: u32) -> (bool, RECT) {
            self.state
                .borrow_mut()
                .menu_rects
                .pop_front()
                .unwrap_or((false, RECT::default()))
        }

        fn map_window_points(&mut self, target: HWND, points: &mut [POINT; 2]) {
            let original = *points;
            points[0].x += 10;
            points[0].y += 20;
            points[1].x += 30;
            points[1].y += 40;
            self.state
                .borrow_mut()
                .mapped
                .push((target as usize, original));
        }

        fn invalidate_rect(&mut self, window: HWND, rect: &RECT) {
            self.state
                .borrow_mut()
                .invalidated
                .push((window as usize, *rect));
        }

        fn current_executable(&mut self) -> Option<String> {
            self.state.borrow().executable.clone()
        }

        fn open_notify_settings(&mut self) -> (u32, HKEY) {
            let result = self.state.borrow().root_result;
            (result.0, result.1 as HKEY)
        }

        fn enumerate_notify_setting(&mut self, _root: HKEY, index: u32, name: &mut [u16]) -> u32 {
            let state = self.state.borrow();
            if let Some(value) = state.notify_names.get(index as usize) {
                copy_into(name, &wide(value));
                0
            } else {
                5
            }
        }

        fn open_notify_setting(&mut self, _root: HKEY, _name: &[u16]) -> (u32, HKEY) {
            let result = self
                .state
                .borrow_mut()
                .entry_results
                .pop_front()
                .unwrap_or((5, 0));
            (result.0, result.1 as HKEY)
        }

        fn query_notify_executable(
            &mut self,
            _entry: HKEY,
            stored: &mut [u16],
            kind: &mut REG_VALUE_TYPE,
        ) -> u32 {
            let result = self
                .state
                .borrow_mut()
                .query_results
                .pop_front()
                .unwrap_or((5, 0, None, false));
            if result.0 == 0 {
                *kind = result.1;
                if result.3 {
                    stored.fill(u16::from(b'x'));
                } else if let Some(value) = result.2 {
                    copy_into(stored, &wide(&value));
                }
            }
            result.0
        }

        fn mark_promoted(&mut self, _entry: HKEY) -> u32 {
            self.state.borrow_mut().mark_calls += 1;
            self.state.borrow().mark_result
        }

        fn close_registry_key(&mut self, key: HKEY) {
            self.state.borrow_mut().closed_keys.push(key as usize);
        }

        fn percent_icon(&mut self, size: i32, percent: u8) -> Option<HICON> {
            self.state.borrow_mut().percent_calls.push((size, percent));
            self.state
                .borrow_mut()
                .percent_icons
                .pop_front()
                .flatten()
                .map(|icon| icon as HICON)
        }
    }

    fn basic_view(tooltip: &str) -> TrayView {
        TrayView {
            state: 0,
            look: words::Look::Paired,
            tooltip: tooltip.to_owned(),
            peer_row: String::new(),
            question: None,
            progress_received: 0,
            progress_total: 0,
            progress_percent: None,
            sending: false,
            firmware_line: String::new(),
            menu: vec![
                TrayMenuRow::Info {
                    id: 11,
                    label: "Version".to_owned(),
                },
                TrayMenuRow::Separator,
                TrayMenuRow::Command {
                    command: TrayCommand::Autostart,
                    label: "Start".to_owned(),
                    enabled: true,
                    checked: Some(false),
                },
            ],
        }
    }

    fn file_question() -> FileOffer {
        FileOffer {
            id: 7,
            total: 1024,
            files: vec![FileEntry {
                name: "notes.txt".to_owned(),
                size: 1024,
            }],
        }
    }

    fn icon_pixels(icon: HICON, size: i32) -> Vec<u32> {
        unsafe {
            let mut bitmap = ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromHICON(icon, &mut bitmap), GdiplusOk);
            let mut pixels = Vec::with_capacity((size * size) as usize);
            for y in 0..size {
                for x in 0..size {
                    let mut color = 0u32;
                    assert_eq!(GdipBitmapGetPixel(bitmap, x, y, &mut color), GdiplusOk);
                    pixels.push(color);
                }
            }
            GdipDisposeImage(bitmap.cast());
            pixels
        }
    }

    #[test]
    fn gdiplus_startup_refuses_an_unsupported_version() {
        assert!(GdiplusSession::with_version(0).is_none());
    }

    #[test]
    fn progress_icons_use_the_native_rounded_tile_and_typographic_text() {
        let _gdiplus = GdiplusSession::start().expect("GDI+ is an inbox Windows component");
        let size = small_icon_size().max(16);
        let percent_icon = |percent| percent_icon_at_size(size, percent);

        for (percent, expected_text) in [(0, "0"), (9, "9"), (10, "10"), (99, "99")] {
            assert_eq!(percent.min(99).to_string(), expected_text);
            let icon = percent_icon(percent).expect("the percent icon was drawn");
            let pixels = icon_pixels(icon, size);
            let corners = [
                pixels[0],
                pixels[size as usize - 1],
                pixels[(size as usize - 1) * size as usize],
                pixels[(size * size - 1) as usize],
            ];
            assert!(
                corners.iter().all(|color| color >> 24 == 0),
                "the rounded tile must leave transparent corners for percent {percent}"
            );
            assert!(
                pixels.contains(&COLOR_TILE),
                "percent {percent} did not draw the C++ tile color"
            );
            assert!(
                pixels.contains(&COLOR_TEXT),
                "percent {percent} did not draw white text"
            );
            assert!(
                pixels[(size / 2 * size + size / 2) as usize] >> 24 != 0,
                "percent {percent} left the tile center transparent"
            );
            unsafe {
                DestroyIcon(icon);
            }
        }

        let at_ninety_nine = percent_icon(99).expect("99 percent icon");
        let at_two_fifty_five = percent_icon(255).expect("clamped percent icon");
        assert_eq!(
            icon_pixels(at_ninety_nine, size),
            icon_pixels(at_two_fifty_five, size),
            "progress must clamp at 99 percent like the C++ helper"
        );
        unsafe {
            DestroyIcon(at_ninety_nine);
            DestroyIcon(at_two_fifty_five);
        }

        let mut platform = SystemTrayPlatform;
        let platform_icon = platform
            .percent_icon(size, 50)
            .expect("the platform adapter returned the percent icon");
        platform.destroy_icon(platform_icon);
    }

    #[test]
    fn attach_requires_a_window_and_successful_shell_notification() {
        let (mut tray, state) = FakePlatform::make(|state| {
            state.notify_result = false;
            state.loads.push_back(ICON as usize);
        });

        tray.attach(ptr::null_mut());
        assert!(state.borrow().notifications.is_empty());

        tray.attach(WINDOW);
        let state = state.borrow();
        assert_eq!(state.notifications.len(), 1);
        let added = &state.notifications[0];
        assert_eq!(added.action, NIM_ADD);
        assert_eq!(added.flags, NIF_ICON | NIF_MESSAGE);
        assert_eq!(added.callback, TRAY_CALLBACK_MESSAGE);
        assert_eq!(added.icon, ICON as usize);
        assert!(!tray.icon_shown);
        assert_eq!(
            tray.take_messages(),
            ["the Windows shell refused the tray icon"]
        );
    }

    #[test]
    fn reattaching_after_promotion_registers_the_icon_without_retrying_promotion() {
        let executable = r"C:\Tools\helper.exe".to_owned();
        let (mut tray, state) = FakePlatform::make(|state| {
            state.notify_result = true;
            state.executable = Some(executable.clone());
            state.root_result = (0, ROOT_KEY as usize);
            state.notify_names = vec!["matching".to_owned()];
            state.entry_results.push_back((0, ENTRY_KEY as usize));
            state
                .query_results
                .push_back((0, REG_SZ, Some(executable.clone()), false));
            state.mark_result = 0;
        });

        tray.attach(WINDOW);
        assert!(tray.promoted);
        assert_eq!(
            tray.take_messages(),
            [
                "tray icon registered with the Windows shell",
                "tray icon promoted to the taskbar",
            ]
        );

        tray.detach();
        tray.attach(WINDOW);

        assert_eq!(tray.promote_attempts, 1);
        assert_eq!(
            tray.take_messages(),
            ["tray icon registered with the Windows shell"]
        );
        assert_eq!(state.borrow().mark_calls, 1);
    }

    #[test]
    fn the_tray_lifecycle_updates_icons_tooltips_progress_and_balloons() {
        let (mut tray, state) = FakePlatform::make(|state| {
            state.notify_result = true;
            state.executable = Some(r"C:\Tools\helper.exe".to_owned());
            state.loads.extend([0usize, ICON as usize, ICON as usize]);
            state.default_icons.push_back(FALLBACK_ICON as usize);
            state.percent_icons.push_back(Some(PERCENT_ICON as usize));
        });

        tray.attach(WINDOW);
        assert_eq!(
            tray.take_messages(),
            ["tray icon registered with the Windows shell"]
        );
        {
            let state = state.borrow();
            assert_eq!(state.notifications.len(), 1);
            assert_eq!(state.notifications[0].icon, FALLBACK_ICON as usize);
            assert_eq!(
                state.timers,
                vec![(WINDOW as usize, TRAY_PROMOTE_TIMER_ID, PROMOTE_RETRY_MS)]
            );
        }
        let before_repeat_attach = state.borrow().notifications.len();
        tray.attach(WINDOW);
        assert_eq!(state.borrow().notifications.len(), before_repeat_attach);

        let mut off_view = basic_view("connected on A");
        off_view.look = words::Look::Off;
        off_view.progress_received = 1;
        off_view.progress_total = 4;
        off_view.progress_percent = Some(25);
        tray.sync(
            &off_view,
            &[
                PresenceEvent::Balloon {
                    message: "warning".to_owned(),
                    warning: true,
                },
                PresenceEvent::Balloon {
                    message: "information".to_owned(),
                    warning: false,
                },
            ],
        );
        {
            let state = state.borrow();
            let update = state
                .notifications
                .iter()
                .find(|entry| entry.action == NIM_MODIFY && entry.flags == (NIF_ICON | NIF_TIP))
                .expect("the tray tooltip was updated");
            assert_eq!(update.icon, PERCENT_ICON as usize);
            assert_eq!(update.tip, "connected on A");
            assert!(state.notifications.iter().any(|entry| {
                entry.action == NIM_MODIFY
                    && entry.flags == NIF_INFO
                    && entry.info == "warning"
                    && entry.info_flags == NIIF_WARNING
                    && entry.info_title == "DeskHopPlus"
            }));
            assert!(state.notifications.iter().any(|entry| {
                entry.action == NIM_MODIFY
                    && entry.flags == NIF_INFO
                    && entry.info == "information"
                    && entry.info_flags == NIIF_INFO
            }));
        }

        tray.sync(&off_view, &[]);
        tray.sync(&basic_view("connected on A"), &[]);
        {
            let state = state.borrow();
            let newest = state
                .notifications
                .iter()
                .rev()
                .find(|entry| entry.action == NIM_MODIFY && entry.flags == (NIF_ICON | NIF_TIP))
                .expect("the tooltip changed");
            assert_eq!(newest.icon, ICON as usize);
            assert_eq!(newest.tip, "connected on A");
            assert_eq!(state.percent_calls, vec![(16, 25)]);
            assert_eq!(state.destroyed_icons, vec![PERCENT_ICON as usize]);
        }

        let mut attention = basic_view("attention");
        attention.look = words::Look::Attention;
        tray.sync(&attention, &[]);
        assert_eq!(state.borrow().loads.len(), 0);

        let mut asked = basic_view("question");
        asked.question = Some(file_question());
        asked.progress_percent = Some(50);
        tray.sync(&asked, &[]);
        assert!(!state.borrow().destroyed_icons.is_empty());

        tray.detach();
        {
            let state = state.borrow();
            assert_eq!(state.notifications.last().unwrap().action, NIM_DELETE);
            assert!(
                state
                    .killed_timers
                    .contains(&(WINDOW as usize, TRAY_PROMOTE_TIMER_ID))
            );
        }
        let before = state.borrow().notifications.len();
        tray.detach();
        assert_eq!(state.borrow().notifications.len(), before);
        drop(tray);
        {
            let state = state.borrow();
            assert!(state.destroyed_icons.contains(&(FALLBACK_ICON as usize)));
            assert!(state.destroyed_icons.contains(&(ICON as usize)));
        }
    }

    #[test]
    fn missing_windows_icons_and_windows_do_not_fabricate_tray_entries() {
        let (mut tray, state) = FakePlatform::make(|state| {
            state.notify_result = true;
        });
        let view = basic_view("tooltip");

        tray.sync(
            &view,
            &[PresenceEvent::Balloon {
                message: "ignored".to_owned(),
                warning: false,
            }],
        );
        tray.attach(WINDOW);
        {
            let state = state.borrow();
            assert_eq!(state.notifications.len(), 2);
            assert_eq!(state.notifications[0].action, NIM_ADD);
            assert_eq!(state.notifications[0].icon, 0);
            assert_eq!(state.notifications[1].action, NIM_MODIFY);
            assert_eq!(state.notifications[1].flags, NIF_ICON | NIF_TIP);
            assert_eq!(state.notifications[1].icon, 0);
            assert_eq!(state.notifications[1].tip, "tooltip");
        }
        let before = state.borrow().notifications.len();
        tray.sync(&view, &[]);
        assert_eq!(state.borrow().notifications.len(), before);

        tray.detach();
        let before_second_detach = state.borrow().notifications.len();
        assert_eq!(before_second_detach, before + 1);
        tray.detach();
        assert_eq!(state.borrow().notifications.len(), before_second_detach);
    }

    #[test]
    fn callbacks_build_every_menu_row_and_translate_every_command() {
        let (mut tray, state) = FakePlatform::make(|state| {
            state.notify_result = true;
            state.cursor = POINT { x: 12, y: 34 };
            state.track_result = MENU_ID_QUIT;
            state.menu_ids = vec![
                MENU_ID_PROGRESS,
                MENU_ID_ABORT_RECEIVE,
                MENU_ID_AUTOSTART,
                MENU_ID_DEBUG_LOGGING,
                MENU_ID_CONFIG_PAGE,
                MENU_ID_UPDATE_FIRMWARE,
                MENU_ID_QUIT,
                MENU_ID_ACCEPT_FILES,
                MENU_ID_DECLINE_FILES,
                MENU_ID_ABORT_SEND,
            ];
        });
        assert_eq!(
            tray.on_callback(WM_CONTEXTMENU as LPARAM, false, false),
            None
        );

        let commands = [
            TrayCommand::Autostart,
            TrayCommand::DebugLogging,
            TrayCommand::ConfigPage,
            TrayCommand::UpdateFirmware,
            TrayCommand::Quit,
            TrayCommand::AcceptFiles,
            TrayCommand::DeclineFiles,
            TrayCommand::AbortReceive,
            TrayCommand::AbortSend,
        ];
        let mut view = basic_view("menu");
        view.menu = vec![TrayMenuRow::Info {
            id: 1,
            label: "Info".to_owned(),
        }];
        for (index, command) in commands.into_iter().enumerate() {
            view.menu.push(if index % 2 == 0 {
                TrayMenuRow::Separator
            } else {
                TrayMenuRow::Command {
                    command,
                    label: format!("{command:?}"),
                    enabled: index % 3 != 0,
                    checked: [Some(true), Some(false), None][index % 3],
                }
            });
        }
        view.menu.push(TrayMenuRow::Command {
            command: TrayCommand::Autostart,
            label: "Autostart".to_owned(),
            enabled: true,
            checked: Some(false),
        });
        view.menu.push(TrayMenuRow::Command {
            command: TrayCommand::DebugLogging,
            label: "Debug".to_owned(),
            enabled: true,
            checked: Some(false),
        });
        view.menu.push(TrayMenuRow::Command {
            command: TrayCommand::Quit,
            label: "Every command".to_owned(),
            enabled: true,
            checked: None,
        });
        for command in commands {
            view.menu.push(TrayMenuRow::Command {
                command,
                label: format!("again-{command:?}"),
                enabled: true,
                checked: None,
            });
        }
        tray.sync(&view, &[]);
        tray.attach(WINDOW);

        assert_eq!(
            tray.on_callback(WM_RBUTTONUP as LPARAM, true, false),
            Some(TrayCommand::Quit)
        );
        {
            let state = state.borrow();
            assert!(state.foreground.contains(&(WINDOW as usize)));
            assert!(
                state
                    .timers
                    .contains(&(WINDOW as usize, MENU_READ_TIMER_ID, 10))
            );
            assert!(
                state
                    .tracked
                    .contains(&(MENU as usize, WINDOW as usize, 12, 34))
            );
            assert!(
                state
                    .killed_timers
                    .contains(&(WINDOW as usize, MENU_READ_TIMER_ID))
            );
            assert!(state.destroyed_menus.contains(&(MENU as usize)));
            assert!(state.appended.iter().any(|(flags, id, text)| {
                *id == MENU_ID_AUTOSTART as usize
                    && *flags == (MF_STRING | MF_ENABLED | MF_CHECKED)
                    && text == "Autostart"
            }));
            assert!(state.appended.iter().any(|(flags, id, text)| {
                *id == MENU_ID_DEBUG_LOGGING as usize
                    && *flags == (MF_STRING | MF_ENABLED)
                    && text == "Debug"
            }));
            assert!(
                state
                    .appended
                    .iter()
                    .any(|(flags, _, _)| *flags == (MF_STRING | MF_GRAYED))
            );
        }

        let command_ids = [
            (MENU_ID_AUTOSTART, TrayCommand::Autostart),
            (MENU_ID_DEBUG_LOGGING, TrayCommand::DebugLogging),
            (MENU_ID_CONFIG_PAGE, TrayCommand::ConfigPage),
            (MENU_ID_UPDATE_FIRMWARE, TrayCommand::UpdateFirmware),
            (MENU_ID_QUIT, TrayCommand::Quit),
            (MENU_ID_ACCEPT_FILES, TrayCommand::AcceptFiles),
            (MENU_ID_DECLINE_FILES, TrayCommand::DeclineFiles),
            (MENU_ID_ABORT_RECEIVE, TrayCommand::AbortReceive),
            (MENU_ID_ABORT_SEND, TrayCommand::AbortSend),
        ];
        for (index, (id, expected)) in command_ids.into_iter().enumerate() {
            state.borrow_mut().track_result = id;
            let message = [WM_RBUTTONUP, WM_LBUTTONUP, WM_CONTEXTMENU][index % 3];
            assert_eq!(
                tray.on_callback(message as LPARAM, false, false),
                Some(expected)
            );
        }
        state.borrow_mut().track_result = u32::MAX;
        assert_eq!(tray.on_callback(WM_RBUTTONUP as LPARAM, false, false), None);

        let mut progress_view = view.clone();
        progress_view.progress_received = 1;
        progress_view.progress_total = 4;
        progress_view.progress_percent = Some(25);
        tray.sync(&progress_view, &[]);
        state.borrow_mut().track_result = MENU_ID_ABORT_RECEIVE;
        assert_eq!(
            tray.on_callback(WM_RBUTTONUP as LPARAM, false, false),
            Some(TrayCommand::AbortReceive)
        );
        assert_eq!(tray.on_callback(WM_APP as LPARAM, false, false), None);

        state.borrow_mut().menu = 0;
        assert_eq!(tray.on_callback(WM_RBUTTONUP as LPARAM, false, false), None);
        state.borrow_mut().menu = MENU as usize;
        tray.detach();
        assert_eq!(tray.on_callback(WM_RBUTTONUP as LPARAM, false, false), None);

        let mut with_question = view;
        with_question.question = Some(file_question());
        tray.sync(&with_question, &[]);
        assert_eq!(
            tray.on_callback(NIN_BALLOONUSERCLICK as LPARAM, false, false),
            Some(TrayCommand::AcceptFiles)
        );
        with_question.question = None;
        tray.sync(&with_question, &[]);
        assert_eq!(
            tray.on_callback(NIN_BALLOONUSERCLICK as LPARAM, false, false),
            None
        );
    }

    #[test]
    fn null_window_bookkeeping_never_touches_the_shell() {
        let (mut tray, state) = FakePlatform::make(|state| {
            state.notify_result = true;
            state.loads.push_back(ICON as usize);
        });
        tray.attach(WINDOW);
        tray.attach(WINDOW);
        assert_eq!(state.borrow().notifications.len(), 1);

        tray.window = ptr::null_mut();
        tray.sync(
            &basic_view("no window"),
            &[PresenceEvent::Balloon {
                message: "ignored".to_owned(),
                warning: false,
            }],
        );
        tray.on_timer();
        tray.detach();
        assert_eq!(
            state.borrow().notifications.len(),
            1,
            "only the original add may reach the shell"
        );
    }

    #[test]
    fn an_open_progress_menu_refreshes_only_when_needed_and_invalidates_its_visible_rows() {
        let (mut tray, state) = FakePlatform::make(|state| {
            state.current_thread = 7;
        });
        let mut view = basic_view("menu before opening");
        view.progress_received = 1;
        view.progress_total = 4;
        view.progress_percent = Some(25);
        tray.sync(&view, &[]);
        assert!(state.borrow().menu_texts.is_empty());

        tray.open_menu = Some(MENU as usize);
        tray.menu_has_progress = false;
        view.tooltip = "menu without progress".to_owned();
        tray.sync(&view, &[]);
        assert!(state.borrow().menu_texts.is_empty());

        tray.menu_has_progress = true;
        tray.shown_percent = Some(25);
        tray.shown_total = 4;
        view.tooltip = "unchanged progress".to_owned();
        tray.sync(&view, &[]);
        assert!(state.borrow().menu_texts.is_empty());

        state.borrow_mut().set_menu_result = false;
        tray.shown_percent = Some(10);
        view.tooltip = "failed text update".to_owned();
        tray.sync(&view, &[]);
        assert_eq!(state.borrow().menu_texts.len(), 1);
        assert!(state.borrow().enabled_menus.is_empty());

        state.borrow_mut().set_menu_result = true;
        tray.shown_percent = Some(10);
        view.progress_received = 0;
        view.progress_total = 0;
        view.progress_percent = None;
        view.tooltip = "transfer ended".to_owned();
        tray.sync(&view, &[]);
        {
            let state = state.borrow();
            assert_eq!(
                state.menu_texts.last().unwrap(),
                &(
                    MENU as usize,
                    MENU_ID_PROGRESS,
                    "No longer receiving".to_owned()
                )
            );
            assert_eq!(
                state.enabled_menus.last(),
                Some(&(MENU as usize, MENU_ID_ABORT_RECEIVE, false))
            );
        }

        struct PopupCase {
            name: &'static str,
            popup_sequence: Vec<usize>,
            popup_thread: Option<(usize, u32)>,
            popup_menu: Option<(usize, usize)>,
            menu_ids: Vec<u32>,
            menu_rects: Vec<(bool, RECT)>,
            invalid: Option<RECT>,
        }

        let first = RECT {
            left: 10,
            top: 10,
            right: 20,
            bottom: 20,
        };
        let second = RECT {
            left: 15,
            top: 15,
            right: 30,
            bottom: 30,
        };
        let cases = [
            PopupCase {
                name: "no popup",
                popup_sequence: vec![0],
                popup_thread: None,
                popup_menu: None,
                menu_ids: Vec::new(),
                menu_rects: Vec::new(),
                invalid: None,
            },
            PopupCase {
                name: "another thread",
                popup_sequence: vec![OTHER_WINDOW as usize, 0],
                popup_thread: Some((OTHER_WINDOW as usize, 8)),
                popup_menu: Some((OTHER_WINDOW as usize, MENU as usize)),
                menu_ids: vec![MENU_ID_PROGRESS],
                menu_rects: vec![(true, first)],
                invalid: None,
            },
            PopupCase {
                name: "another menu",
                popup_sequence: vec![OTHER_WINDOW as usize, 0],
                popup_thread: Some((OTHER_WINDOW as usize, 7)),
                popup_menu: Some((OTHER_WINDOW as usize, 99)),
                menu_ids: vec![MENU_ID_PROGRESS],
                menu_rects: vec![(true, first)],
                invalid: None,
            },
            PopupCase {
                name: "missing progress row",
                popup_sequence: vec![OTHER_WINDOW as usize, 0],
                popup_thread: Some((OTHER_WINDOW as usize, 7)),
                popup_menu: Some((OTHER_WINDOW as usize, MENU as usize)),
                menu_ids: vec![123],
                menu_rects: vec![(true, first)],
                invalid: None,
            },
            PopupCase {
                name: "missing item rect",
                popup_sequence: vec![OTHER_WINDOW as usize, 0],
                popup_thread: Some((OTHER_WINDOW as usize, 7)),
                popup_menu: Some((OTHER_WINDOW as usize, MENU as usize)),
                menu_ids: vec![MENU_ID_PROGRESS],
                menu_rects: vec![(false, first)],
                invalid: None,
            },
            PopupCase {
                name: "progress row only",
                popup_sequence: vec![OTHER_WINDOW as usize, 0],
                popup_thread: Some((OTHER_WINDOW as usize, 7)),
                popup_menu: Some((OTHER_WINDOW as usize, MENU as usize)),
                menu_ids: vec![MENU_ID_PROGRESS],
                menu_rects: vec![(true, first), (false, RECT::default())],
                invalid: Some(RECT {
                    left: 20,
                    top: 30,
                    right: 50,
                    bottom: 60,
                }),
            },
            PopupCase {
                name: "progress and following row",
                popup_sequence: vec![OTHER_WINDOW as usize, 0],
                popup_thread: Some((OTHER_WINDOW as usize, 7)),
                popup_menu: Some((OTHER_WINDOW as usize, MENU as usize)),
                menu_ids: vec![MENU_ID_PROGRESS],
                menu_rects: vec![(true, first), (true, second)],
                invalid: Some(RECT {
                    left: 20,
                    top: 30,
                    right: 60,
                    bottom: 70,
                }),
            },
        ];

        for case in cases {
            {
                let mut state = state.borrow_mut();
                state.popup_sequence = case.popup_sequence;
                state.popup_index = 0;
                state.popup_threads.clear();
                if let Some(value) = case.popup_thread {
                    state.popup_threads.insert(value.0, value.1);
                }
                state.popup_menus.clear();
                if let Some(value) = case.popup_menu {
                    state.popup_menus.insert(value.0, value.1);
                }
                state.menu_ids = case.menu_ids;
                state.menu_rects = case.menu_rects.into();
                state.invalidated.clear();
                state.enabled_menus.clear();
                state.menu_texts.clear();
            }
            tray.shown_percent = Some(99);
            tray.shown_total = 99;
            view.progress_received = 1;
            view.progress_total = 4;
            view.progress_percent = Some(25);
            view.tooltip = case.name.to_owned();
            tray.sync(&view, &[]);
            let state = state.borrow();
            assert_eq!(state.enabled_menus.len(), 1, "{}", case.name);
            assert_eq!(
                state.invalidated.len(),
                usize::from(case.invalid.is_some()),
                "{}",
                case.name
            );
            if let Some(expected) = case.invalid {
                let (window, actual) = state.invalidated[0];
                assert_eq!(window, OTHER_WINDOW as usize);
                assert_eq!(
                    (actual.left, actual.top, actual.right, actual.bottom),
                    (expected.left, expected.top, expected.right, expected.bottom)
                );
            }
        }
    }

    #[test]
    fn promotion_retries_four_times_before_reporting_the_overflow_fallback() {
        let (mut tray, state) = FakePlatform::make(|state| {
            state.executable = Some(r"C:\Tools\helper.exe".to_owned());
        });
        tray.on_timer();
        assert!(state.borrow().killed_timers.is_empty());

        tray.window = WINDOW;
        for _ in 0..PROMOTE_ATTEMPTS {
            tray.on_timer();
        }
        let state = state.borrow();
        assert_eq!(tray.promote_attempts, PROMOTE_ATTEMPTS);
        assert_eq!(
            state
                .timers
                .iter()
                .filter(|(_, id, _)| *id == TRAY_PROMOTE_TIMER_ID)
                .count(),
            PROMOTE_ATTEMPTS - 1
        );
        drop(state);
        assert_eq!(
            tray.take_messages(),
            vec![
                "could not promote the tray icon to the taskbar; it may sit in the overflow until it is turned on in Settings (see the README)"
                    .to_owned()
            ]
        );
    }

    #[test]
    fn promotion_handles_a_missing_executable_every_registry_outcome_and_success() {
        let (mut tray, state) = FakePlatform::make(|state| {
            state.root_result = (5, 0);
        });
        tray.window = WINDOW;
        tray.on_timer();
        assert!(tray.take_messages().is_empty());
        assert!(state.borrow().timers.is_empty());

        {
            let mut state = state.borrow_mut();
            state.executable = Some(r"C:\Tools\helper.exe".to_owned());
            state.root_result = (0, ROOT_KEY as usize);
            state.notify_names = [
                "cannot-open",
                "cannot-read",
                "wrong-kind",
                "different-path",
                "without-nul",
                "cannot-mark",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect();
            state.entry_results.extend([
                (5, 0),
                (0, ENTRY_KEY as usize),
                (0, ENTRY_KEY as usize),
                (0, ENTRY_KEY as usize),
                (0, ENTRY_KEY as usize),
                (0, ENTRY_KEY as usize),
            ]);
            state.query_results.extend([
                (5, 0, None, false),
                (0, 1, None, false),
                (0, REG_SZ, Some(r"D:\Other\helper.exe".to_owned()), false),
                (0, REG_SZ, None, true),
                (0, REG_SZ, Some(r"C:\Tools\helper.exe".to_owned()), false),
            ]);
            state.mark_result = 5;
        }
        tray.on_timer();
        {
            let state = state.borrow();
            assert_eq!(state.mark_calls, 1);
            assert!(!tray.promoted);
            assert_eq!(state.closed_keys[0], ENTRY_KEY as usize);
            assert_eq!(state.closed_keys.last(), Some(&(ROOT_KEY as usize)));
            assert_eq!(state.closed_keys.len(), 6);
            assert!(
                state
                    .timers
                    .iter()
                    .any(|(_, id, _)| *id == TRAY_PROMOTE_TIMER_ID)
            );
        }

        state.borrow_mut().notify_names.clear();
        tray.on_timer();
        assert_eq!(
            state.borrow().closed_keys.last(),
            Some(&(ROOT_KEY as usize))
        );

        {
            let mut state = state.borrow_mut();
            state.notify_names = vec!["matching".to_owned()];
            state.entry_results.push_back((0, ENTRY_KEY as usize));
            state.query_results.push_back((
                0,
                REG_SZ,
                Some(r"c:\tools\HELPER.EXE".to_owned()),
                false,
            ));
            state.mark_result = 0;
        }
        tray.on_timer();
        assert!(tray.promoted);
        assert_eq!(
            tray.take_messages(),
            vec!["tray icon promoted to the taskbar".to_owned()]
        );
        assert_eq!(state.borrow().mark_calls, 2);
    }

    #[test]
    fn dpi_lookup_uses_the_desktop_context_and_clamps_unusable_values() {
        struct FakeDisplay {
            dc: HDC,
            dpi: i32,
            released: Vec<usize>,
        }

        impl DisplayMetricsApi for FakeDisplay {
            fn get_dc(&mut self) -> HDC {
                self.dc
            }

            fn device_caps(&mut self, _dc: HDC) -> i32 {
                self.dpi
            }

            fn release_dc(&mut self, dc: HDC) {
                self.released.push(dc as usize);
            }
        }

        let mut no_desktop = FakeDisplay {
            dc: ptr::null_mut(),
            dpi: 144,
            released: Vec::new(),
        };
        assert_eq!(small_icon_size_with(&mut no_desktop), 16);
        assert!(no_desktop.released.is_empty());

        let mut zero_dpi = FakeDisplay {
            dc: DC,
            dpi: 0,
            released: Vec::new(),
        };
        assert_eq!(small_icon_size_with(&mut zero_dpi), 0);
        assert_eq!(zero_dpi.released, vec![DC as usize]);

        let mut normal_dpi = FakeDisplay {
            dc: DC,
            dpi: 144,
            released: Vec::new(),
        };
        assert_eq!(small_icon_size_with(&mut normal_dpi), 24);
        let mut system_display = SystemDisplayMetricsApi;
        let dc = system_display.get_dc();
        let _ = system_display.device_caps(dc);
        system_display.release_dc(dc);
        assert!(small_icon_size() > 0);
    }

    #[test]
    fn gdiplus_startup_rejects_every_failed_status_and_zero_token() {
        for (status, token) in [(0, 0), (-1, 7), (-1, 0)] {
            assert!(
                GdiplusSession::with_startup(1, |output, input| {
                    assert_eq!(input.GdiplusVersion, 1);
                    *output = token;
                    status
                })
                .is_none()
            );
        }
        assert!(
            GdiplusSession::with_startup(1, |output, _| {
                *output = 0;
                GdiplusOk
            })
            .is_none()
        );
    }

    struct FakePercentApi {
        fail_at: Option<usize>,
        icon: Option<HICON>,
        calls: usize,
    }

    impl FakePercentApi {
        fn status(&mut self) -> i32 {
            let status = if self.fail_at == Some(self.calls) {
                -1
            } else {
                GdiplusOk
            };
            self.calls += 1;
            status
        }
    }

    impl PercentIconApi for FakePercentApi {
        fn create_bitmap(
            &mut self,
            _width: i32,
            _height: i32,
            _stride: i32,
            _format: i32,
            _bitmap: &mut *mut GpBitmap,
        ) -> i32 {
            self.status()
        }

        fn image_graphics(
            &mut self,
            _image: *mut GpBitmap,
            _graphics: &mut *mut GpGraphics,
        ) -> i32 {
            self.status()
        }

        fn graphics_clear(&mut self, _graphics: *mut GpGraphics, _color: u32) -> i32 {
            self.status()
        }

        fn smoothing_mode(&mut self, _graphics: *mut GpGraphics, _mode: i32) -> i32 {
            self.status()
        }

        fn text_rendering_hint(&mut self, _graphics: *mut GpGraphics, _hint: i32) -> i32 {
            self.status()
        }

        fn create_path(&mut self, _fill_mode: i32, _path: &mut *mut GpPath) -> i32 {
            self.status()
        }

        fn add_path_arc(
            &mut self,
            _path: *mut GpPath,
            _bounds: RectF,
            _start: f32,
            _sweep: f32,
        ) -> i32 {
            self.status()
        }

        fn close_path_figure(&mut self, _path: *mut GpPath) -> i32 {
            self.status()
        }

        fn create_solid_fill(&mut self, _color: u32, _brush: &mut *mut GpSolidFill) -> i32 {
            self.status()
        }

        fn fill_path(
            &mut self,
            _graphics: *mut GpGraphics,
            _brush: *mut GpBrush,
            _path: *mut GpPath,
        ) -> i32 {
            self.status()
        }

        fn create_font_family(&mut self, _family: PCWSTR, _output: &mut *mut GpFontFamily) -> i32 {
            self.status()
        }

        fn create_font(
            &mut self,
            _family: *const GpFontFamily,
            _size: f32,
            _style: i32,
            _unit: i32,
            _font: &mut *mut GpFont,
        ) -> i32 {
            self.status()
        }

        fn generic_typographic(&mut self, _format: &mut *mut GpStringFormat) -> i32 {
            self.status()
        }

        fn set_format_align(&mut self, _format: *mut GpStringFormat, _align: i32) -> i32 {
            self.status()
        }

        fn set_format_line_align(&mut self, _format: *mut GpStringFormat, _align: i32) -> i32 {
            self.status()
        }

        fn draw_string(
            &mut self,
            _graphics: *mut GpGraphics,
            _text: PCWSTR,
            _font: *const GpFont,
            _layout: &RectF,
            _format: *const GpStringFormat,
            _brush: *const GpBrush,
        ) -> i32 {
            self.status()
        }

        fn create_hicon(&mut self, _bitmap: *mut GpBitmap, icon: &mut HICON) -> i32 {
            let status = self.status();
            if status == GdiplusOk
                && let Some(value) = self.icon
            {
                *icon = value;
            }
            status
        }
    }

    #[test]
    fn every_gdiplus_drawing_stage_fails_cleanly_and_complete_success_returns_an_icon() {
        for fail_at in 0..=20 {
            let mut api = FakePercentApi {
                fail_at: Some(fail_at),
                icon: Some(PERCENT_ICON),
                calls: 0,
            };
            assert!(
                percent_icon_with(&mut api, 16, 42).is_none(),
                "GDI+ stage {fail_at} should refuse the icon"
            );
        }

        let mut success = FakePercentApi {
            fail_at: None,
            icon: Some(PERCENT_ICON),
            calls: 0,
        };
        assert_eq!(percent_icon_with(&mut success, 16, 255), Some(PERCENT_ICON));
        assert_eq!(success.calls, 21);

        let mut overflow = FakePercentApi {
            fail_at: None,
            icon: Some(PERCENT_ICON),
            calls: 0,
        };
        assert!(percent_icon_with(&mut overflow, i32::MAX, 1).is_none());
        assert_eq!(overflow.calls, 0);

        let mut no_icon = FakePercentApi {
            fail_at: None,
            icon: None,
            calls: 0,
        };
        assert!(percent_icon_with(&mut no_icon, 16, 1).is_none());
    }

    #[test]
    fn system_platform_adapters_forward_safe_win32_operations() {
        let mut platform = SystemTrayPlatform;
        let size = platform.icon_size();
        let module = platform.module_handle();
        let _ = platform.load_image(module, ptr::null(), size);
        let fallback = platform.load_default_icon();
        platform.destroy_icon(fallback);

        let data = icon_data(ptr::null_mut());
        let _ = platform.notify_icon(NIM_DELETE, &data);

        let menu = platform.create_popup_menu();
        platform.append_menu(menu, MF_STRING, 1, &wide("one"));
        assert_eq!(platform.menu_item_count(menu), 1);
        assert_eq!(platform.menu_item_id(menu, 0), 1);
        let _ = platform.menu_item_rect(menu, 0);
        let mut text = wide("changed");
        let _ = platform.set_menu_text(menu, 1, &mut text);
        platform.enable_menu(menu, 1, true);
        platform.enable_menu(menu, 1, false);

        let point = platform.cursor_position();
        platform.set_foreground(ptr::null_mut());
        platform.set_timer(ptr::null_mut(), TRAY_PROMOTE_TIMER_ID, 1);
        platform.kill_timer(ptr::null_mut(), TRAY_PROMOTE_TIMER_ID);
        let _ = platform.track_popup_menu(
            ptr::null_mut(),
            ptr::null_mut(),
            POINT {
                x: point.x,
                y: point.y,
            },
        );
        let popup = platform.find_popup(ptr::null_mut());
        let _ = platform.window_thread(popup);
        let _ = platform.current_thread();
        let _ = platform.window_menu(popup);
        let _ = platform.menu_item_id(ptr::null_mut(), 0);
        let _ = platform.menu_item_rect(ptr::null_mut(), 0);

        let mut points = [POINT { x: 1, y: 2 }, POINT { x: 3, y: 4 }];
        platform.map_window_points(popup, &mut points);
        platform.invalidate_rect(
            ptr::null_mut(),
            &RECT {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1,
            },
        );
        assert!(platform.current_executable().is_some());

        let (_, root) = platform.open_notify_settings();
        let mut name = [0u16; 256];
        let _ = platform.enumerate_notify_setting(root, 0, &mut name);
        let (_, entry) = platform.open_notify_setting(root, &wide("deskhopplus-unit-test-missing"));
        let mut stored = [0u16; 260];
        let mut kind: REG_VALUE_TYPE = 0;
        let _ = platform.query_notify_executable(entry, &mut stored, &mut kind);
        let _ = platform.mark_promoted(ptr::null_mut());
        platform.close_registry_key(entry);
        platform.close_registry_key(root);
        platform.destroy_menu(menu);
    }
}
