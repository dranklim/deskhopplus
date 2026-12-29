// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Platform-neutral presence, notification, and menu decisions for the tray.

use std::collections::VecDeque;

use crate::clip::FileOffer;
use crate::words;

const HAS_BULK_SESSION: &[u8] = &[
    words::HELPER_CONNECTED,
    words::HELPER_CONNECTED_CONFIG_MODE,
    words::HELPER_RECONNECTING_REPEATEDLY,
    words::HELPER_LISTENER_DETECTED,
];

pub const MENU_ID_STATUS: u32 = 1;
pub const MENU_ID_AUTOSTART: u32 = 2;
pub const MENU_ID_QUIT: u32 = 4;
pub const MENU_ID_FILE_SUMMARY: u32 = 5;
pub const MENU_ID_ACCEPT_FILES: u32 = 6;
pub const MENU_ID_DECLINE_FILES: u32 = 7;
pub const MENU_ID_PROGRESS: u32 = 8;
pub const MENU_ID_ABORT_RECEIVE: u32 = 9;
pub const MENU_ID_ABORT_SEND: u32 = 10;
pub const MENU_ID_VERSION: u32 = 11;
pub const MENU_ID_PEER: u32 = 12;
pub const MENU_ID_DEBUG_LOGGING: u32 = 13;
pub const MENU_ID_CONFIG_PAGE: u32 = 14;
pub const MENU_ID_UPDATE_FIRMWARE: u32 = 15;
pub const MENU_ID_FIRMWARE_ROW: u32 = 16;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PresenceEvent {
    Balloon { message: String, warning: bool },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrayCommand {
    AcceptFiles,
    DeclineFiles,
    AbortReceive,
    AbortSend,
    Autostart,
    DebugLogging,
    ConfigPage,
    UpdateFirmware,
    Quit,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TrayMenuRow {
    Separator,
    Info {
        id: u32,
        label: String,
    },
    Command {
        command: TrayCommand,
        label: String,
        enabled: bool,
        checked: Option<bool>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrayView {
    pub state: u8,
    pub look: words::Look,
    pub tooltip: String,
    pub peer_row: String,
    pub question: Option<FileOffer>,
    pub progress_received: u64,
    pub progress_total: u64,
    pub progress_percent: Option<u8>,
    pub sending: bool,
    pub firmware_line: String,
    pub menu: Vec<TrayMenuRow>,
}

#[derive(Debug, Default)]
pub struct TrayModel {
    state: u8,
    peer: Option<bool>,
    question: Option<FileOffer>,
    progress_received: u64,
    progress_total: u64,
    sending: bool,
    firmware_sent: u32,
    firmware_total: u32,
    firmware_note: String,
    announced: bool,
    events: VecDeque<PresenceEvent>,
}

impl TrayModel {
    pub fn show_state(&mut self, state: u8) {
        let changed = state != self.state;
        self.state = state;
        if changed {
            self.announced = false;
        }
        if !HAS_BULK_SESSION.contains(&state) {
            self.peer = None;
        }
        if !self.announced && words::state_names_a_remedy(state) {
            self.announced = true;
            self.events.push_back(PresenceEvent::Balloon {
                message: words::state_message(state).to_owned(),
                warning: true,
            });
        }
    }

    pub fn show_peer(&mut self, connected: bool) {
        self.peer = Some(connected);
    }

    pub fn show_sending(&mut self, sending: bool) {
        self.sending = sending;
    }

    pub fn show_progress(&mut self, received: u64, total: u64) {
        self.progress_received = received;
        self.progress_total = total;
    }

    pub fn ask_about_files(&mut self, offer: &FileOffer) {
        self.question = Some(offer.clone());
        self.events.push_back(PresenceEvent::Balloon {
            message: format!(
                "Files from the other computer: {} Click this to accept, or use the DeskHopPlus icon to decline.",
                summary(offer)
            ),
            warning: true,
        });
    }

    pub fn withdraw_file_question(&mut self, id: u32) {
        if self.question.as_ref().is_some_and(|offer| offer.id == id) {
            self.question = None;
        }
    }

    pub fn take_question(&mut self) -> Option<FileOffer> {
        self.question.take()
    }

    pub fn show_firmware(&mut self, sent: u32, total: u32) {
        if sent == self.firmware_sent && total == self.firmware_total {
            return;
        }
        self.firmware_sent = sent;
        self.firmware_total = total;
        if total > 0 {
            self.firmware_note.clear();
        }
    }

    pub fn note_firmware(&mut self, message: &str, warning: bool) {
        self.firmware_sent = 0;
        self.firmware_total = 0;
        self.firmware_note = message.to_owned();
        self.events.push_back(PresenceEvent::Balloon {
            message: message.to_owned(),
            warning,
        });
    }

    pub fn tell_user(&mut self, message: &str) {
        self.events.push_back(PresenceEvent::Balloon {
            message: message.to_owned(),
            warning: true,
        });
    }

    pub fn tell_news(&mut self, message: &str) {
        self.events.push_back(PresenceEvent::Balloon {
            message: message.to_owned(),
            warning: false,
        });
    }

    pub fn take_events(&mut self) -> Vec<PresenceEvent> {
        self.events.drain(..).collect()
    }

    pub fn view(&self) -> TrayView {
        let question_summary = self.question.as_ref().map(summary).unwrap_or_default();
        let peer_row = words::peer_row(self.state, self.peer);
        let firmware_line = self.firmware_line();
        TrayView {
            state: self.state,
            look: words::look(self.state, self.question.is_some()),
            tooltip: words::tooltip(
                self.state,
                &question_summary,
                self.progress_received,
                self.progress_total,
                self.sending,
                &peer_row,
                &firmware_line,
            ),
            peer_row,
            question: self.question.clone(),
            progress_received: self.progress_received,
            progress_total: self.progress_total,
            progress_percent: (self.progress_total > 0).then(|| {
                (self.progress_received.saturating_mul(100) / self.progress_total).min(99) as u8
            }),
            sending: self.sending,
            firmware_line,
            menu: self.menu(),
        }
    }

    pub fn menu(&self) -> Vec<TrayMenuRow> {
        let mut rows = vec![
            TrayMenuRow::Info {
                id: MENU_ID_VERSION,
                label: words::release_row(),
            },
            TrayMenuRow::Separator,
            TrayMenuRow::Info {
                id: MENU_ID_STATUS,
                label: self.status_message(),
            },
        ];
        let peer = words::peer_row(self.state, self.peer);
        if !peer.is_empty() {
            rows.push(TrayMenuRow::Info {
                id: MENU_ID_PEER,
                label: peer,
            });
        }
        if let Some(question) = &self.question {
            rows.push(TrayMenuRow::Separator);
            rows.push(TrayMenuRow::Info {
                id: MENU_ID_FILE_SUMMARY,
                label: summary(question),
            });
            rows.push(TrayMenuRow::Command {
                command: TrayCommand::AcceptFiles,
                label: "Accept and start the transfer".to_owned(),
                enabled: true,
                checked: None,
            });
            rows.push(TrayMenuRow::Command {
                command: TrayCommand::DeclineFiles,
                label: "Decline".to_owned(),
                enabled: true,
                checked: None,
            });
        }
        if self.progress_total > 0 {
            rows.push(TrayMenuRow::Separator);
            rows.push(TrayMenuRow::Info {
                id: MENU_ID_PROGRESS,
                label: words::progress_row(self.progress_received, self.progress_total),
            });
            rows.push(TrayMenuRow::Command {
                command: TrayCommand::AbortReceive,
                label: "Cancel this transfer".to_owned(),
                enabled: true,
                checked: None,
            });
        }
        if self.sending {
            rows.push(TrayMenuRow::Separator);
            rows.push(TrayMenuRow::Command {
                command: TrayCommand::AbortSend,
                label: "Cancel what is being sent".to_owned(),
                enabled: true,
                checked: None,
            });
        }
        rows.push(TrayMenuRow::Separator);
        rows.push(TrayMenuRow::Command {
            command: TrayCommand::Autostart,
            label: "Start at logon".to_owned(),
            enabled: true,
            checked: Some(false),
        });
        rows.push(TrayMenuRow::Command {
            command: TrayCommand::DebugLogging,
            label: "Debug logging".to_owned(),
            enabled: true,
            checked: Some(false),
        });
        rows.push(TrayMenuRow::Separator);
        rows.push(TrayMenuRow::Command {
            command: TrayCommand::ConfigPage,
            label: "Open config page".to_owned(),
            enabled: true,
            checked: None,
        });
        let firmware = self.firmware_line();
        if !firmware.is_empty() {
            rows.push(TrayMenuRow::Info {
                id: MENU_ID_FIRMWARE_ROW,
                label: firmware,
            });
        }
        rows.push(TrayMenuRow::Command {
            command: TrayCommand::UpdateFirmware,
            label: "Update firmware\u{2026}".to_owned(),
            enabled: self.firmware_total == 0,
            checked: None,
        });
        rows.push(TrayMenuRow::Command {
            command: TrayCommand::Quit,
            label: "Quit DeskHopPlus Helper".to_owned(),
            enabled: true,
            checked: None,
        });
        rows
    }

    fn status_message(&self) -> String {
        let message = words::state_message(self.state);
        if message.is_empty() {
            "Looking for the device".to_owned()
        } else {
            message.to_owned()
        }
    }

    fn firmware_line(&self) -> String {
        if self.firmware_total > 0 {
            words::firmware_row(self.firmware_sent, self.firmware_total)
        } else {
            self.firmware_note.clone()
        }
    }
}

pub fn summary(offer: &FileOffer) -> String {
    let what = if offer.files.len() == 1 {
        offer.files[0].name.clone()
    } else {
        format!("{} files", offer.files.len())
    };
    format!(
        "{what} \u{2014} {}, about {}.",
        words::size_text(offer.total),
        duration_text(offer.estimated_seconds())
    )
}

pub fn duration_text(seconds: u32) -> String {
    if seconds < 60 {
        format!("{} seconds", seconds.max(1))
    } else {
        let minutes = seconds.div_ceil(60);
        if minutes == 1 {
            "a minute".to_owned()
        } else {
            format!("{minutes} minutes")
        }
    }
}
