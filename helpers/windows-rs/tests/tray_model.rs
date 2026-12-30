// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::clip::{FileEntry, FileOffer};
use deskhop_helper::tray_model::{
    MENU_ID_FILE_SUMMARY, MENU_ID_PROGRESS, MENU_ID_STATUS, MENU_ID_VERSION, PresenceEvent,
    TrayCommand, TrayMenuRow, TrayModel,
};
use deskhop_helper::words::{HELPER_CONNECTED, HELPER_NOT_PAIRED};

fn offer() -> FileOffer {
    FileOffer {
        id: 41,
        total: 2 * 1024 * 1024,
        files: vec![
            FileEntry {
                name: "photo.png".to_owned(),
                size: 1024 * 1024,
            },
            FileEntry {
                name: "notes.txt".to_owned(),
                size: 1024 * 1024,
            },
        ],
    }
}

#[test]
fn a_file_offer_is_visible_in_the_tooltip_and_recoverable_from_the_menu() {
    let mut model = TrayModel::default();
    model.show_state(HELPER_CONNECTED);
    model.ask_about_files(&offer());

    let view = model.view();
    assert!(view.tooltip.contains("2 files"));
    assert!(view.tooltip.contains("2.0 MB"));
    assert!(view.question.is_some());
    assert_eq!(
        model.take_events(),
        vec![PresenceEvent::Balloon {
            message: "Files from the other computer: 2 files — 2.0 MB, about 2 minutes. Click this to accept, or use the DeskHopPlus icon to decline.".to_owned(),
            warning: true,
        }]
    );

    let menu = model.menu();
    assert!(menu.iter().any(|row| matches!(
        row,
        TrayMenuRow::Command {
            command: TrayCommand::AcceptFiles,
            enabled: true,
            ..
        }
    )));
    assert!(menu.iter().any(|row| matches!(
        row,
        TrayMenuRow::Command {
            command: TrayCommand::DeclineFiles,
            enabled: true,
            ..
        }
    )));
}

#[test]
fn transfer_progress_replaces_the_icon_and_exposes_cancel_in_the_menu() {
    let mut model = TrayModel::default();
    model.show_progress(1_048_576, 4_194_304);
    model.show_sending(true);

    let view = model.view();
    assert_eq!(view.progress_percent, Some(25));
    assert!(view.tooltip.contains("Receiving 1.0 MB of 4.0 MB — 25%"));
    assert!(model.menu().iter().any(|row| matches!(
        row,
        TrayMenuRow::Command {
            command: TrayCommand::AbortReceive,
            ..
        }
    )));
    assert!(model.menu().iter().any(|row| matches!(
        row,
        TrayMenuRow::Command {
            command: TrayCommand::AbortSend,
            ..
        }
    )));

    model.show_progress(0, 0);
    assert!(!model.menu().iter().any(|row| matches!(
        row,
        TrayMenuRow::Command {
            command: TrayCommand::AbortReceive,
            ..
        }
    )));
}

#[test]
fn info_rows_keep_the_stable_menu_ids_needed_for_live_updates() {
    let mut model = TrayModel::default();
    model.show_state(HELPER_CONNECTED);
    model.ask_about_files(&offer());
    model.show_progress(1_048_576, 4_194_304);

    let menu = model.menu();
    let info_id = |id| {
        menu.iter().find_map(|row| match row {
            TrayMenuRow::Info {
                id: row_id,
                label: _,
            } if *row_id == id => Some(*row_id),
            _ => None,
        })
    };

    assert_eq!(info_id(MENU_ID_VERSION), Some(MENU_ID_VERSION));
    assert_eq!(info_id(MENU_ID_STATUS), Some(MENU_ID_STATUS));
    assert_eq!(info_id(MENU_ID_FILE_SUMMARY), Some(MENU_ID_FILE_SUMMARY));
    assert_eq!(info_id(MENU_ID_PROGRESS), Some(MENU_ID_PROGRESS));
}

#[test]
fn a_remedy_is_announced_once_until_the_state_changes() {
    let mut model = TrayModel::default();
    model.show_state(HELPER_NOT_PAIRED);
    model.show_state(HELPER_NOT_PAIRED);

    assert_eq!(
        model.take_events(),
        vec![PresenceEvent::Balloon {
            message: "Not paired — press the Pair chord (Left Ctrl + Right Shift + P)".to_owned(),
            warning: true,
        }]
    );

    model.show_state(HELPER_CONNECTED);
    model.show_state(HELPER_NOT_PAIRED);
    assert_eq!(model.take_events().len(), 1);
}

#[test]
fn firmware_outcome_stays_in_the_tooltip_and_menu_until_the_next_push() {
    let mut model = TrayModel::default();
    model.show_firmware(512 * 1024, 1024 * 1024);
    model.show_firmware(512 * 1024, 1024 * 1024);
    assert!(model.view().tooltip.contains("Sending firmware — 50%"));

    model.show_firmware(0, 0);
    assert!(!model.view().tooltip.contains("Sending firmware"));

    model.show_firmware(512 * 1024, 1024 * 1024);
    model.note_firmware("Firmware updated: the board is running v1.27 (127)", false);
    assert!(
        model
            .view()
            .tooltip
            .contains("Firmware updated: the board is running v1.27 (127)")
    );
    assert_eq!(
        model.take_events(),
        vec![PresenceEvent::Balloon {
            message: "Firmware updated: the board is running v1.27 (127)".to_owned(),
            warning: false,
        }]
    );

    model.show_firmware(0, 1024 * 1024);
    assert!(
        !model
            .view()
            .tooltip
            .contains("Firmware updated: the board is running v1.27 (127)")
    );
}

#[test]
fn peer_questions_notifications_and_duration_boundaries_are_visible_to_the_user() {
    let mut model = TrayModel::default();
    model.show_state(HELPER_CONNECTED);
    model.show_peer(true);
    assert!(model.view().tooltip.contains("Other computer connected"));
    assert!(model.menu().iter().any(|row| matches!(
        row,
        TrayMenuRow::Info {
            id: deskhop_helper::tray_model::MENU_ID_PEER,
            label
        } if label == "Other computer connected"
    )));

    let mut single = offer();
    single.files.truncate(1);
    assert_eq!(
        deskhop_helper::tray_model::summary(&single),
        "photo.png \u{2014} 2.0 MB, about 2 minutes."
    );
    assert_eq!(deskhop_helper::tray_model::duration_text(0), "1 seconds");
    assert_eq!(deskhop_helper::tray_model::duration_text(60), "a minute");
    assert_eq!(deskhop_helper::tray_model::duration_text(61), "2 minutes");

    model.ask_about_files(&offer());
    model.withdraw_file_question(999);
    assert!(model.view().question.is_some());
    model.withdraw_file_question(41);
    assert!(model.view().question.is_none());

    model.tell_user("warning");
    model.tell_news("news");
    assert_eq!(
        model.take_events(),
        vec![
            PresenceEvent::Balloon {
                message: "Files from the other computer: 2 files \u{2014} 2.0 MB, about 2 minutes. Click this to accept, or use the DeskHopPlus icon to decline.".to_owned(),
                warning: true,
            },
            PresenceEvent::Balloon {
                message: "warning".to_owned(),
                warning: true,
            },
            PresenceEvent::Balloon {
                message: "news".to_owned(),
                warning: false,
            },
        ]
    );

    model.show_firmware(1, 1024);
    model.note_firmware("done", false);
    model.show_firmware(0, 0);
    assert_eq!(model.view().firmware_line, "done");
    assert!(model.take_question().is_none());
}
