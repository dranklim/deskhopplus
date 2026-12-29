// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg(windows)]

//! Win32 notification-area icon, menu, balloon, and taskbar promotion.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::iter;
use std::ptr;

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, GetDC, GetDeviceCaps, InvalidateRect, LOGPIXELSX, MapWindowPoints, ReleaseDC,
    UnionRect,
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
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, EnableMenuItem,
    FindWindowExW, FindWindowW, GetCursorPos, GetMenuItemCount, GetMenuItemID, GetMenuItemRect,
    GetWindowThreadProcessId, HICON, HMENU, ICONINFO, IDI_APPLICATION, IMAGE_ICON, KillTimer,
    LR_DEFAULTCOLOR, LoadIconW, LoadImageW, MENUITEMINFOW, MF_BYCOMMAND, MF_CHECKED, MF_ENABLED,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, MIIM_STRING, MN_GETHMENU, SendMessageW,
    SetForegroundWindow, SetMenuItemInfoW, SetTimer, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, WM_APP, WM_CONTEXTMENU, WM_LBUTTONUP, WM_RBUTTONUP,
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

pub struct WinTray {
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
        Self {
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
}

impl WinTray {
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
            unsafe {
                KillTimer(self.window, TRAY_PROMOTE_TIMER_ID);
            }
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
        self.icon_shown = unsafe { Shell_NotifyIconW(NIM_ADD, &data) } != 0;
        if self.icon_shown && !self.promoted {
            self.promote();
        }
    }

    fn remove_icon(&mut self) {
        if !self.icon_shown || self.window.is_null() {
            return;
        }
        let data = icon_data(self.window);
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &data);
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
            self.digit_icon = desired_digit.and_then(percent_icon);
            self.digit_percent = desired_digit;
        }
        let icon = self
            .digit_icon
            .filter(|_| desired_digit.is_some())
            .unwrap_or_else(|| self.icon_for(view.look));
        let wide = wide(&view.tooltip);
        let mut data = icon_data(self.window);
        data.uFlags = NIF_ICON | NIF_TIP;
        data.hIcon = icon;
        copy_into(&mut data.szTip, &wide);
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    fn balloon(&self, message: &str, warning: bool) {
        if !self.icon_shown || self.window.is_null() {
            return;
        }
        let mut data = icon_data(self.window);
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
        copy_into(&mut data.szInfoTitle, &wide("DeskHopPlus"));
        copy_into(&mut data.szInfo, &wide(message));
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    fn icon_for(&mut self, look: words::Look) -> HICON {
        let index = match look {
            words::Look::Paired => 0,
            words::Look::Off => 1,
            words::Look::Attention => 2,
        };
        let resource = [ID_PAIRED, ID_OFF, ID_ATTENTION][index] as PCWSTR;
        if self.looks[index].is_none() {
            let size = small_icon_size();
            let module = unsafe { GetModuleHandleW(ptr::null()) };
            let mut loaded =
                unsafe { LoadImageW(module, resource, IMAGE_ICON, size, size, LR_DEFAULTCOLOR) }
                    as HICON;
            if loaded.is_null() {
                loaded = unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION) };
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
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return None;
        }
        for row in &view.menu {
            match row {
                TrayMenuRow::Separator => unsafe {
                    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
                },
                TrayMenuRow::Info { id, label } => {
                    let text = wide(label);
                    unsafe {
                        AppendMenuW(menu, MF_STRING | MF_GRAYED, *id as usize, text.as_ptr());
                    }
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
                    unsafe {
                        AppendMenuW(menu, flags, command_id(*command) as usize, text.as_ptr());
                    }
                }
            }
        }

        let mut point = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut point);
            SetForegroundWindow(self.window);
            SetTimer(self.window, MENU_READ_TIMER_ID, 10, None);
        }
        self.open_menu = Some(menu as usize);
        self.menu_has_progress = view.progress_percent.is_some();
        self.shown_percent = view.progress_percent.map(i32::from);
        self.shown_total = 0;
        let chosen = unsafe {
            TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                self.window,
                ptr::null(),
            )
        } as u32;
        unsafe {
            KillTimer(self.window, MENU_READ_TIMER_ID);
            DestroyMenu(menu);
        }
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
        let info = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STRING,
            dwTypeData: text.as_mut_ptr(),
            ..MENUITEMINFOW::default()
        };
        let menu = menu as _;
        let changed = unsafe { SetMenuItemInfoW(menu, MENU_ID_PROGRESS, 0, &info) } != 0;
        if !changed {
            return;
        }
        unsafe {
            EnableMenuItem(
                menu,
                MENU_ID_ABORT_RECEIVE,
                MF_BYCOMMAND | if enabled { MF_ENABLED } else { MF_GRAYED },
            );
        }
        self.shown_percent = percent;
        self.shown_total = view.progress_total;
        self.invalidate_progress_rows(menu);
    }

    fn invalidate_progress_rows(&self, menu: HMENU) {
        let popup_class = w!("#32768");
        let mut popup = unsafe { FindWindowW(popup_class, ptr::null()) };
        while !popup.is_null() {
            let same_thread = unsafe { GetWindowThreadProcessId(popup, ptr::null_mut()) }
                == unsafe { GetCurrentThreadId() };
            if same_thread
                && unsafe { SendMessageW(popup, MN_GETHMENU, 0, 0) } as usize == menu as usize
            {
                let position = (0..unsafe { GetMenuItemCount(menu) })
                    .find(|position| unsafe { GetMenuItemID(menu, *position) } == MENU_ID_PROGRESS)
                    .map(|position| position as u32);
                if let Some(position) = position {
                    let mut rows = RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    };
                    if unsafe { GetMenuItemRect(ptr::null_mut(), menu, position, &mut rows) } != 0 {
                        let mut below = rows;
                        if unsafe {
                            GetMenuItemRect(ptr::null_mut(), menu, position + 1, &mut below)
                        } != 0
                        {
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
                        unsafe {
                            MapWindowPoints(ptr::null_mut(), popup, points.as_mut_ptr(), 2);
                            rows = RECT {
                                left: points[0].x,
                                top: points[0].y,
                                right: points[1].x,
                                bottom: points[1].y,
                            };
                            InvalidateRect(popup, &rows, 0);
                        }
                    }
                }
                break;
            }
            popup = unsafe { FindWindowExW(ptr::null_mut(), popup, popup_class, ptr::null()) };
        }
    }

    fn promote(&mut self) {
        if self.window.is_null() {
            return;
        }
        self.promote_attempts += 1;
        unsafe {
            KillTimer(self.window, TRAY_PROMOTE_TIMER_ID);
        }
        let Ok(executable) = std::env::current_exe() else {
            return;
        };
        let executable = executable.to_string_lossy();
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
        if opened == 0 {
            let mut index = 0u32;
            while !self.promoted {
                let mut name = [0u16; 256];
                let mut length = name.len() as u32;
                let enumerated = unsafe {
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
                };
                if enumerated != 0 {
                    break;
                }
                index += 1;
                let mut entry: HKEY = ptr::null_mut();
                if unsafe {
                    RegOpenKeyExW(
                        root,
                        name.as_ptr(),
                        0,
                        KEY_QUERY_VALUE | KEY_SET_VALUE,
                        &mut entry,
                    )
                } != 0
                {
                    continue;
                }
                let value_name = wide("ExecutablePath");
                let mut stored = [0u16; 260];
                let mut bytes =
                    u32::try_from(stored.len() * std::mem::size_of::<u16>()).unwrap_or(u32::MAX);
                let mut kind: REG_VALUE_TYPE = 0;
                let read = unsafe {
                    RegQueryValueExW(
                        entry,
                        value_name.as_ptr(),
                        ptr::null(),
                        &mut kind,
                        stored.as_mut_ptr().cast(),
                        &mut bytes,
                    )
                };
                if read == 0 && kind == REG_SZ {
                    let length = stored
                        .iter()
                        .position(|character| *character == 0)
                        .unwrap_or(stored.len());
                    let stored = String::from_utf16_lossy(&stored[..length]);
                    if stored.eq_ignore_ascii_case(&executable) {
                        let promoted_name = wide("IsPromoted");
                        let one = 1u32;
                        self.promoted = unsafe {
                            RegSetValueExW(
                                entry,
                                promoted_name.as_ptr(),
                                0,
                                REG_DWORD,
                                (&one as *const u32).cast(),
                                std::mem::size_of::<u32>() as u32,
                            )
                        } == 0;
                    }
                }
                unsafe {
                    RegCloseKey(entry);
                }
            }
            unsafe {
                RegCloseKey(root);
            }
        }

        if self.promoted {
            self.messages
                .push_back("tray icon promoted to the taskbar".to_owned());
        } else if self.promote_attempts < PROMOTE_ATTEMPTS {
            unsafe {
                SetTimer(self.window, TRAY_PROMOTE_TIMER_ID, PROMOTE_RETRY_MS, None);
            }
        } else {
            self.messages.push_back(
                "could not promote the tray icon to the taskbar; it may sit in the overflow until it is turned on in Settings (see the README)"
                    .to_owned(),
            );
        }
    }

    fn destroy_digit_icon(&mut self) {
        if let Some(icon) = self.digit_icon.take() {
            unsafe {
                DestroyIcon(icon);
            }
        }
    }
}

impl Drop for WinTray {
    fn drop(&mut self) {
        self.detach();
        for icon in self.looks.iter_mut().filter_map(Option::take) {
            unsafe {
                DestroyIcon(icon);
            }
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

fn small_icon_size() -> i32 {
    let dc = unsafe { GetDC(ptr::null_mut()) };
    let dpi = if dc.is_null() {
        96
    } else {
        unsafe { GetDeviceCaps(dc, LOGPIXELSX as i32) }
    };
    if !dc.is_null() {
        unsafe {
            ReleaseDC(ptr::null_mut(), dc);
        }
    }
    ((16i32 * dpi.max(1)) + 48) / 96
}

fn percent_icon(percent: u8) -> Option<HICON> {
    let size = small_icon_size().max(16);
    let dc = unsafe { GetDC(ptr::null_mut()) };
    if dc.is_null() {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..BITMAPINFOHEADER::default()
        },
        ..BITMAPINFO::default()
    };
    let mut pixels: *mut c_void = ptr::null_mut();
    let color =
        unsafe { CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, ptr::null_mut(), 0) };
    unsafe {
        ReleaseDC(ptr::null_mut(), dc);
    }
    if color.is_null() || pixels.is_null() {
        return None;
    }
    let bytes =
        unsafe { std::slice::from_raw_parts_mut(pixels.cast::<u8>(), (size * size * 4) as usize) };
    draw_percent_tile(bytes, size, percent.min(99));

    let mask_stride = ((size + 15) / 16) * 2;
    let mask_bits = vec![0u8; (mask_stride * size) as usize];
    let mask = unsafe { CreateBitmap(size, size, 1, 1, mask_bits.as_ptr().cast::<c_void>()) };
    if mask.is_null() {
        unsafe {
            DeleteObject(color.cast());
        }
        return None;
    }
    let icon_info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = unsafe { CreateIconIndirect(&icon_info) };
    unsafe {
        DeleteObject(mask.cast());
        DeleteObject(color.cast());
    }
    (!icon.is_null()).then_some(icon)
}

fn draw_percent_tile(bytes: &mut [u8], size: i32, percent: u8) {
    bytes.fill(0);
    let radius = (size * 22 + 50) / 100;
    for y in 0..size {
        for x in 0..size {
            let cx = if x < radius {
                radius - x
            } else if x >= size - radius {
                x - (size - radius - 1)
            } else {
                0
            };
            let cy = if y < radius {
                radius - y
            } else if y >= size - radius {
                y - (size - radius - 1)
            } else {
                0
            };
            if cx > 0 && cy > 0 && cx * cx + cy * cy > radius * radius {
                continue;
            }
            let offset = ((y * size + x) * 4) as usize;
            bytes[offset] = 235;
            bytes[offset + 1] = 112;
            bytes[offset + 2] = 46;
            bytes[offset + 3] = 255;
        }
    }

    let text = if percent < 10 {
        format!("{percent}")
    } else {
        format!("{percent:02}")
    };
    let count = text.len() as i32;
    let digit_width = (size * 34) / 100;
    let digit_height = (size * 56) / 100;
    let gap = (size * 4) / 100;
    let total_width = digit_width * count + gap * (count - 1);
    let mut left = (size - total_width) / 2;
    let top = (size - digit_height) / 2;
    let thickness = (size / 11).max(1);
    for character in text.bytes() {
        let mask = seven_segment_mask(character.saturating_sub(b'0'));
        draw_segments(
            bytes,
            size,
            SegmentGeometry {
                left,
                top,
                width: digit_width,
                height: digit_height,
                thickness,
                mask,
            },
        );
        left += digit_width + gap;
    }
}

fn seven_segment_mask(digit: u8) -> u8 {
    [
        0b0111_1110,
        0b0011_0000,
        0b0110_1101,
        0b0111_1001,
        0b0011_0011,
        0b0101_1011,
        0b0101_1111,
        0b0111_0000,
        0b0111_1111,
        0b0111_1011,
    ][usize::from(digit.min(9))]
}

struct SegmentGeometry {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    thickness: i32,
    mask: u8,
}

fn draw_segments(bytes: &mut [u8], size: i32, geometry: SegmentGeometry) {
    let SegmentGeometry {
        left,
        top,
        width,
        height,
        thickness,
        mask,
    } = geometry;
    let middle = top + (height - thickness) / 2;
    let bottom = top + height - thickness;
    let right = left + width - thickness;
    let segments = [
        (left + thickness, top, right - thickness, top + thickness),
        (right, top + thickness, left + width, middle),
        (right, middle + thickness, left + width, bottom),
        (
            left + thickness,
            bottom,
            right - thickness,
            bottom + thickness,
        ),
        (left, middle + thickness, left + thickness, bottom),
        (left, top + thickness, left + thickness, middle),
        (
            left + thickness,
            middle,
            right - thickness,
            middle + thickness,
        ),
    ];
    for (index, segment) in segments.into_iter().enumerate() {
        if mask & (1 << index) == 0 {
            continue;
        }
        fill_rect(bytes, size, segment.0, segment.1, segment.2, segment.3);
    }
}

fn fill_rect(bytes: &mut [u8], size: i32, left: i32, top: i32, right: i32, bottom: i32) {
    for y in top.max(0)..bottom.min(size) {
        for x in left.max(0)..right.min(size) {
            let offset = ((y * size + x) * 4) as usize;
            bytes[offset..offset + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }
}
