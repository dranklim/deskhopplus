// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use deskhop_helper::config_service::{Answer, ConfigService};
use deskhop_helper::core::{
    self, DH_CFG_IMAGE_DATA_HEAD_SIZE, DH_CFG_IMAGE_KIND_BEGIN, DH_CFG_IMAGE_KIND_DATA,
    DH_CFG_IMAGE_KIND_FINISH, DH_MSG_CFG_GET, DH_MSG_CFG_IMAGE, DH_MSG_CFG_IMAGE_ACK,
    DH_MSG_CFG_VALUE,
};
use deskhop_helper::fw_image::{
    FW_IMAGE_BASE, FW_IMAGE_PAGE, FW_IMAGE_PAGES, FW_IMAGE_SIZE, FW_UF2_FAMILY_RP2040,
};
use deskhop_helper::fw_update::{
    FIRMWARE_MAX_BYTES, FIRMWARE_VERSION_FIELD, FirmwareUpdate, FirmwareUpdateEvent,
    read_firmware_file,
};

type Outgoing = Rc<RefCell<VecDeque<(u8, Vec<u8>)>>>;
type Answers = Rc<RefCell<VecDeque<(u32, Answer)>>>;

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn whole_uf2(version: u16) -> Vec<u8> {
    let mut file = vec![0; FW_IMAGE_PAGES as usize * 512];
    for page in 0..FW_IMAGE_PAGES {
        let at = page as usize * 512;
        put_u32(&mut file, at, 0x0A32_4655);
        put_u32(&mut file, at + 4, 0x9E5D_5157);
        put_u32(&mut file, at + 8, 0x0000_2000);
        put_u32(&mut file, at + 12, FW_IMAGE_BASE + page * FW_IMAGE_PAGE);
        put_u32(&mut file, at + 16, FW_IMAGE_PAGE);
        put_u32(&mut file, at + 20, page);
        put_u32(&mut file, at + 24, FW_IMAGE_PAGES);
        put_u32(&mut file, at + 28, FW_UF2_FAMILY_RP2040);
        file[at + 32..at + 32 + FW_IMAGE_PAGE as usize].fill(0);
        put_u32(&mut file, at + 508, 0x0AB1_6F30);
    }

    let metadata_page = (FW_IMAGE_SIZE - 4096) / FW_IMAGE_PAGE;
    let payload = metadata_page as usize * 512 + 32;
    file[payload] = 0x0d;
    file[payload + 1] = 0xf0;
    file[payload + 4..payload + 6].copy_from_slice(&version.to_le_bytes());
    file
}

fn board_ack(body: &[u8], total: u32) -> [u8; core::DH_CFG_IMAGE_ACK_BODY_SIZE] {
    let kind = body[0];
    let offset = match kind {
        DH_CFG_IMAGE_KIND_BEGIN => 0,
        DH_CFG_IMAGE_KIND_DATA => {
            let offset = u32::from_le_bytes(body[1..5].try_into().unwrap());
            let length = u16::from_le_bytes(body[5..7].try_into().unwrap()) as u32;
            assert_eq!(body.len(), DH_CFG_IMAGE_DATA_HEAD_SIZE + length as usize);
            offset + length
        }
        DH_CFG_IMAGE_KIND_FINISH => total,
        other => panic!("unexpected firmware frame kind {other}"),
    };

    let mut ack = [0; core::DH_CFG_IMAGE_ACK_BODY_SIZE];
    ack[0] = kind;
    ack[1..5].copy_from_slice(&offset.to_le_bytes());
    ack[5] = 0;
    ack
}

fn value_answer(bytes: [u8; core::DH_CFG_VALUE_SLOT]) -> Vec<u8> {
    let mut body = vec![0; 10];
    body[0] = FIRMWARE_VERSION_FIELD;
    body[1] = 0;
    body[2..].copy_from_slice(&bytes);
    body
}

struct TemporaryDirectory(PathBuf);

impl TemporaryDirectory {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "deskhopplus-firmware-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn firmware_files_are_read_exactly_as_selected() {
    let directory = TemporaryDirectory::new("valid");
    let path = directory.0.join("deskhop.uf2");
    let expected = b"a complete firmware image";
    fs::write(&path, expected).unwrap();

    assert_eq!(read_firmware_file(&path).unwrap(), expected);
}

#[test]
fn a_missing_firmware_file_reports_the_platform_open_error() {
    let directory = TemporaryDirectory::new("missing");
    let path = directory.0.join("missing.uf2");

    assert_eq!(
        read_firmware_file(&path).unwrap_err(),
        "the file could not be opened (error 2)"
    );
}

#[test]
fn empty_and_oversized_firmware_files_are_refused() {
    let directory = TemporaryDirectory::new("size");
    let empty = directory.0.join("empty.uf2");
    let oversized = directory.0.join("oversized.uf2");
    fs::write(&empty, []).unwrap();
    fs::write(&oversized, vec![0; FIRMWARE_MAX_BYTES as usize + 1]).unwrap();

    assert_eq!(
        read_firmware_file(&empty).unwrap_err(),
        "the file could not be read"
    );
    assert_eq!(
        read_firmware_file(&oversized).unwrap_err(),
        "the file could not be read"
    );
}

#[test]
fn a_directory_is_not_accepted_as_a_firmware_file() {
    let directory = TemporaryDirectory::new("directory");

    let error = read_firmware_file(&directory.0).unwrap_err();
    assert!(
        error == "the file could not be read"
            || error.starts_with("the file could not be opened (error "),
        "unexpected directory error: {error}"
    );
}

#[cfg(windows)]
#[test]
fn firmware_reading_keeps_the_cpp_no_writer_sharing_rule() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let directory = TemporaryDirectory::new("sharing");
    let path = directory.0.join("deskhop.uf2");
    fs::write(&path, b"firmware").unwrap();
    let _writer = fs::OpenOptions::new()
        .write(true)
        .share_mode(FILE_SHARE_READ)
        .open(&path)
        .unwrap();

    assert_eq!(
        read_firmware_file(&path).unwrap_err(),
        "the file could not be opened (error 32)"
    );
}

#[test]
fn a_complete_push_survives_reboot_and_proves_the_running_version() {
    let outgoing = Rc::new(RefCell::new(VecDeque::<(u8, Vec<u8>)>::new()));
    let answers = Rc::new(RefCell::new(VecDeque::<(u32, Answer)>::new()));

    let send_out = Rc::clone(&outgoing);
    let done_answers = Rc::clone(&answers);
    let mut config = ConfigService::new(
        move |kind, body| {
            send_out.borrow_mut().push_back((kind, body.to_vec()));
            true
        },
        |_| {},
        move |cookie, answer| {
            done_answers.borrow_mut().push_back((cookie, answer));
        },
    );
    let mut update = FirmwareUpdate::default();
    update
        .start(&whole_uf2(1107), 0, &mut config, true)
        .expect("valid image was refused");

    let total = FW_IMAGE_SIZE;
    let finished = loop {
        let (kind, body) = outgoing
            .borrow_mut()
            .pop_front()
            .expect("the update stopped before the finish");
        assert_eq!(kind, DH_MSG_CFG_IMAGE);
        let ack = board_ack(&body, total);
        assert!(config.received(DH_MSG_CFG_IMAGE_ACK, &ack, 1));
        let (cookie, answer) = answers
            .borrow_mut()
            .pop_front()
            .expect("the simulated board ACK was not delivered");
        let events = update.answer(cookie, answer, 1, &mut config);
        if let Some(event) = events
            .into_iter()
            .find(|event| matches!(event, FirmwareUpdateEvent::Written { .. }))
        {
            break event;
        }
    };
    assert_eq!(
        finished,
        FirmwareUpdateEvent::Written {
            expected_version: Some(1107)
        }
    );
    assert!(outgoing.borrow().is_empty());

    assert_eq!(
        update.session_changed(false, 10, &mut config),
        vec![FirmwareUpdateEvent::BoardWentDown]
    );
    assert!(update.session_changed(false, 11, &mut config).is_empty());
    assert_eq!(
        update.session_changed(true, 20, &mut config),
        vec![
            FirmwareUpdateEvent::BoardReturned,
            FirmwareUpdateEvent::VersionRequested,
        ]
    );
    let (kind, body) = outgoing
        .borrow_mut()
        .pop_front()
        .expect("the rebooted board was not asked for its version");
    assert_eq!(kind, core::DH_MSG_CFG_GET);
    assert_eq!(body, [FIRMWARE_VERSION_FIELD]);

    let mut running = [0; core::DH_CFG_VALUE_SLOT];
    running[..2].copy_from_slice(&1107u16.to_le_bytes());
    let value = value_answer(running);
    assert!(config.received(DH_MSG_CFG_VALUE, &value, 21));
    let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
    let events = update.answer(cookie, answer, 21, &mut config);
    assert_eq!(
        events,
        vec![FirmwareUpdateEvent::Finished {
            verdict: deskhop_helper::fw_push::FwVerdict::Updated,
            reported: 1107,
            expected_version: Some(1107),
        }]
    );
}

#[test]
fn a_board_refusal_stops_the_push_and_preserves_its_reason() {
    let outgoing = Rc::new(RefCell::new(VecDeque::<(u8, Vec<u8>)>::new()));
    let answers = Rc::new(RefCell::new(VecDeque::<(u32, Answer)>::new()));
    let send_out = Rc::clone(&outgoing);
    let done_answers = Rc::clone(&answers);
    let mut config = ConfigService::new(
        move |kind, body| {
            send_out.borrow_mut().push_back((kind, body.to_vec()));
            true
        },
        |_| {},
        move |cookie, answer| {
            done_answers.borrow_mut().push_back((cookie, answer));
        },
    );
    let mut update = FirmwareUpdate::default();
    update
        .start(&whole_uf2(1107), 0, &mut config, true)
        .expect("valid image was refused");

    let (_, begin) = outgoing.borrow_mut().pop_front().unwrap();
    let begin_ack = board_ack(&begin, FW_IMAGE_SIZE);
    assert!(config.received(DH_MSG_CFG_IMAGE_ACK, &begin_ack, 1));
    let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
    update.answer(cookie, answer, 1, &mut config);

    let (_, page) = outgoing.borrow_mut().pop_front().unwrap();
    assert_eq!(page[0], DH_CFG_IMAGE_KIND_DATA);
    let mut refused = [0; core::DH_CFG_IMAGE_ACK_BODY_SIZE];
    refused[0] = DH_CFG_IMAGE_KIND_DATA;
    refused[1..5].copy_from_slice(&0u32.to_le_bytes());
    refused[5] = 8;
    assert!(config.received(DH_MSG_CFG_IMAGE_ACK, &refused, 2));
    let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
    let events = update.answer(cookie, answer, 2, &mut config);

    assert!(matches!(
        events.as_slice(),
        [FirmwareUpdateEvent::Failed(reason)]
            if reason.contains("refused a page") && reason.contains('8')
    ));
    assert_eq!(update.phase(), deskhop_helper::fw_push::Phase::Failed);
    assert_eq!(update.request_cookie(), 0);
    assert!(outgoing.borrow().is_empty());
}

#[test]
fn a_reboot_version_mismatch_is_reported_as_not_taken() {
    let outgoing = Rc::new(RefCell::new(VecDeque::<(u8, Vec<u8>)>::new()));
    let answers = Rc::new(RefCell::new(VecDeque::<(u32, Answer)>::new()));
    let send_out = Rc::clone(&outgoing);
    let done_answers = Rc::clone(&answers);
    let mut config = ConfigService::new(
        move |kind, body| {
            send_out.borrow_mut().push_back((kind, body.to_vec()));
            true
        },
        |_| {},
        move |cookie, answer| {
            done_answers.borrow_mut().push_back((cookie, answer));
        },
    );
    let mut update = FirmwareUpdate::default();
    update
        .start(&whole_uf2(1107), 0, &mut config, true)
        .expect("valid image was refused");

    loop {
        let (_, body) = outgoing.borrow_mut().pop_front().unwrap();
        let ack = board_ack(&body, FW_IMAGE_SIZE);
        assert!(config.received(DH_MSG_CFG_IMAGE_ACK, &ack, 1));
        let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
        let events = update.answer(cookie, answer, 1, &mut config);
        if events
            .iter()
            .any(|event| matches!(event, FirmwareUpdateEvent::Written { .. }))
        {
            break;
        }
    }

    assert_eq!(update.tick(8_000, true, &mut config), Vec::new());
    assert!(outgoing.borrow().is_empty());
    assert_eq!(update.tick(8_001, true, &mut config), Vec::new());
    assert!(outgoing.borrow().is_empty());
    assert_eq!(
        update.tick(8_002, true, &mut config),
        vec![FirmwareUpdateEvent::VersionRequested]
    );
    let (kind, body) = outgoing.borrow_mut().pop_front().unwrap();
    assert_eq!(kind, core::DH_MSG_CFG_GET);
    assert_eq!(body, [FIRMWARE_VERSION_FIELD]);

    let mut old = [0; core::DH_CFG_VALUE_SLOT];
    old[..2].copy_from_slice(&1106u16.to_le_bytes());
    assert!(config.received(DH_MSG_CFG_VALUE, &value_answer(old), 8_002));
    let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
    assert_eq!(
        update.answer(cookie, answer, 8_002, &mut config),
        vec![FirmwareUpdateEvent::Finished {
            verdict: deskhop_helper::fw_push::FwVerdict::DidNotTake,
            reported: 1106,
            expected_version: Some(1107),
        }]
    );
}

#[test]
fn an_observed_reboot_gap_asks_for_the_version_as_soon_as_the_board_returns() {
    let outgoing = Rc::new(RefCell::new(VecDeque::<(u8, Vec<u8>)>::new()));
    let answers = Rc::new(RefCell::new(VecDeque::<(u32, Answer)>::new()));
    let send_out = Rc::clone(&outgoing);
    let done_answers = Rc::clone(&answers);
    let mut config = ConfigService::new(
        move |kind, body| {
            send_out.borrow_mut().push_back((kind, body.to_vec()));
            true
        },
        |_| {},
        move |cookie, answer| {
            done_answers.borrow_mut().push_back((cookie, answer));
        },
    );
    let mut update = FirmwareUpdate::default();
    update
        .start(&whole_uf2(1107), 0, &mut config, true)
        .unwrap();
    loop {
        let (_, body) = outgoing.borrow_mut().pop_front().unwrap();
        let ack = board_ack(&body, FW_IMAGE_SIZE);
        assert!(config.received(DH_MSG_CFG_IMAGE_ACK, &ack, 1));
        let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
        if update
            .answer(cookie, answer, 1, &mut config)
            .iter()
            .any(|event| matches!(event, FirmwareUpdateEvent::Written { .. }))
        {
            break;
        }
    }

    assert_eq!(
        update.session_changed(false, 10, &mut config),
        vec![FirmwareUpdateEvent::BoardWentDown]
    );
    assert_eq!(update.phase(), deskhop_helper::fw_push::Phase::Rebooting);
    assert_eq!(
        update.session_changed(true, 20, &mut config),
        vec![
            FirmwareUpdateEvent::BoardReturned,
            FirmwareUpdateEvent::VersionRequested,
        ]
    );
    let (kind, body) = outgoing.borrow_mut().pop_front().unwrap();
    assert_eq!(kind, core::DH_MSG_CFG_GET);
    assert_eq!(body, [FIRMWARE_VERSION_FIELD]);
}

#[test]
fn a_board_that_never_returns_times_out_the_reboot_wait() {
    let outgoing = Rc::new(RefCell::new(VecDeque::<(u8, Vec<u8>)>::new()));
    let answers = Rc::new(RefCell::new(VecDeque::<(u32, Answer)>::new()));
    let send_out = Rc::clone(&outgoing);
    let done_answers = Rc::clone(&answers);
    let mut config = ConfigService::new(
        move |kind, body| {
            send_out.borrow_mut().push_back((kind, body.to_vec()));
            true
        },
        |_| {},
        move |cookie, answer| {
            done_answers.borrow_mut().push_back((cookie, answer));
        },
    );
    let mut update = FirmwareUpdate::default();
    update
        .start(&whole_uf2(1107), 0, &mut config, true)
        .unwrap();
    loop {
        let (_, body) = outgoing.borrow_mut().pop_front().unwrap();
        let ack = board_ack(&body, FW_IMAGE_SIZE);
        assert!(config.received(DH_MSG_CFG_IMAGE_ACK, &ack, 1));
        let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
        if update
            .answer(cookie, answer, 1, &mut config)
            .iter()
            .any(|event| matches!(event, FirmwareUpdateEvent::Written { .. }))
        {
            break;
        }
    }

    assert_ne!(config.read(1, 2), 0);
    assert_eq!(update.tick(30_001, true, &mut config), Vec::new());
    assert_eq!(
        update.tick(30_002, true, &mut config),
        vec![FirmwareUpdateEvent::TimedOut]
    );
    assert_eq!(update.phase(), deskhop_helper::fw_push::Phase::Idle);
}

fn gated_config(enabled: Rc<Cell<bool>>) -> (ConfigService<'static>, Outgoing, Answers) {
    let outgoing = Rc::new(RefCell::new(VecDeque::new()));
    let answers = Rc::new(RefCell::new(VecDeque::new()));
    let send_out = Rc::clone(&outgoing);
    let done_answers = Rc::clone(&answers);
    let config = ConfigService::new(
        move |kind, body| {
            if !enabled.get() {
                return false;
            }
            send_out.borrow_mut().push_back((kind, body.to_vec()));
            true
        },
        |_| {},
        move |cookie, answer| {
            done_answers.borrow_mut().push_back((cookie, answer));
        },
    );
    (config, outgoing, answers)
}

#[test]
fn invalid_busy_and_unrelated_answers_do_not_advance_or_start_work() {
    let enabled = Rc::new(Cell::new(false));
    let (mut config, outgoing, _) = gated_config(enabled);
    let mut update = FirmwareUpdate::default();

    assert!(
        update
            .answer(0, Answer::default(), 0, &mut config)
            .is_empty()
    );
    assert_eq!(
        update.start(&[0; 512], 0, &mut config, true).unwrap_err(),
        "block 0 is not a UF2 block"
    );
    let events = update
        .start(&whole_uf2(1107), 0, &mut config, true)
        .unwrap();
    assert!(matches!(
        events.last(),
        Some(FirmwareUpdateEvent::Failed(reason))
            if reason == "the frame for offset 0 could not be sent"
    ));
    assert!(outgoing.borrow().is_empty());
    assert_eq!(update.phase(), deskhop_helper::fw_push::Phase::Failed);

    let enabled = Rc::new(Cell::new(true));
    let (mut config, _, _) = gated_config(enabled);
    update
        .start(&whole_uf2(1107), 0, &mut config, true)
        .unwrap();
    assert_eq!(
        update
            .start(&whole_uf2(1108), 1, &mut config, true)
            .unwrap_err(),
        "a firmware push is already running"
    );

    assert!(matches!(
        update.session_changed(false, 2, &mut config).as_slice(),
        [FirmwareUpdateEvent::Failed(reason)] if reason == "the session ended partway through"
    ));
    assert!(update.session_changed(false, 3, &mut config).is_empty());

    let mut idle = FirmwareUpdate::default();
    assert!(
        idle.answer(99, Answer::default(), 0, &mut config)
            .is_empty()
    );
    assert!(idle.tick(0, true, &mut config).is_empty());
    assert!(idle.session_changed(true, 0, &mut config).is_empty());
}

#[test]
fn failed_data_and_finish_sends_stop_at_the_frame_that_could_not_leave() {
    let enabled = Rc::new(Cell::new(true));
    let (mut config, outgoing, answers) = gated_config(Rc::clone(&enabled));
    let mut data_failure = FirmwareUpdate::default();
    data_failure
        .start(&whole_uf2(1107), 0, &mut config, true)
        .unwrap();

    let (_, begin) = outgoing.borrow_mut().pop_front().unwrap();
    let begin_ack = board_ack(&begin, FW_IMAGE_SIZE);
    assert!(config.received(DH_MSG_CFG_IMAGE_ACK, &begin_ack, 1));
    let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
    enabled.set(false);
    let events = data_failure.answer(cookie, answer, 1, &mut config);
    assert!(matches!(
        events.last(),
        Some(FirmwareUpdateEvent::Failed(reason))
            if reason == "the frame for offset 0 could not be sent"
    ));

    let enabled = Rc::new(Cell::new(true));
    let (mut config, outgoing, answers) = gated_config(Rc::clone(&enabled));
    let mut finish_failure = FirmwareUpdate::default();
    finish_failure
        .start(&whole_uf2(1107), 0, &mut config, true)
        .unwrap();
    loop {
        let (_, body) = outgoing.borrow_mut().pop_front().unwrap();
        let ack = board_ack(&body, FW_IMAGE_SIZE);
        assert!(config.received(DH_MSG_CFG_IMAGE_ACK, &ack, 1));
        let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
        if body[0] == DH_CFG_IMAGE_KIND_DATA {
            let offset = u32::from_le_bytes(body[1..5].try_into().unwrap());
            let length = u16::from_le_bytes(body[5..7].try_into().unwrap()) as u32;
            if offset + length == FW_IMAGE_SIZE {
                enabled.set(false);
            }
        }
        let events = finish_failure.answer(cookie, answer, 1, &mut config);
        if events
            .iter()
            .any(|event| matches!(event, FirmwareUpdateEvent::Failed(_)))
        {
            assert!(matches!(
                events.last(),
                Some(FirmwareUpdateEvent::Failed(reason))
                    if reason == "the frame for offset 0 could not be sent"
            ));
            break;
        }
    }
}

#[test]
fn a_refused_post_reboot_version_request_stays_pending() {
    let enabled = Rc::new(Cell::new(true));
    let (mut config, outgoing, answers) = gated_config(Rc::clone(&enabled));
    let mut update = FirmwareUpdate::default();
    update
        .start(&whole_uf2(1107), 0, &mut config, true)
        .unwrap();

    loop {
        let (_, body) = outgoing.borrow_mut().pop_front().unwrap();
        let ack = board_ack(&body, FW_IMAGE_SIZE);
        assert!(config.received(DH_MSG_CFG_IMAGE_ACK, &ack, 1));
        let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
        if update
            .answer(cookie, answer, 1, &mut config)
            .iter()
            .any(|event| matches!(event, FirmwareUpdateEvent::Written { .. }))
        {
            break;
        }
    }

    assert_eq!(
        update.session_changed(false, 10, &mut config),
        vec![FirmwareUpdateEvent::BoardWentDown]
    );
    enabled.set(false);
    assert_eq!(
        update.session_changed(true, 20, &mut config),
        vec![FirmwareUpdateEvent::BoardReturned]
    );
    assert_eq!(update.version_cookie(), 0);
}

#[test]
fn a_refused_post_reboot_version_request_is_retried_and_finishes() {
    let enabled = Rc::new(Cell::new(true));
    let (mut config, outgoing, answers) = gated_config(Rc::clone(&enabled));
    let mut update = FirmwareUpdate::default();
    update
        .start(&whole_uf2(1107), 0, &mut config, true)
        .unwrap();

    loop {
        let (_, body) = outgoing.borrow_mut().pop_front().unwrap();
        let ack = board_ack(&body, FW_IMAGE_SIZE);
        assert!(config.received(DH_MSG_CFG_IMAGE_ACK, &ack, 1));
        let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
        if update
            .answer(cookie, answer, 1, &mut config)
            .iter()
            .any(|event| matches!(event, FirmwareUpdateEvent::Written { .. }))
        {
            break;
        }
    }

    assert_eq!(
        update.session_changed(false, 10, &mut config),
        vec![FirmwareUpdateEvent::BoardWentDown]
    );
    let events = update.session_changed(true, 20, &mut config);
    assert_eq!(
        events,
        vec![
            FirmwareUpdateEvent::BoardReturned,
            FirmwareUpdateEvent::VersionRequested
        ]
    );
    let refused_cookie = update.version_cookie();
    assert_ne!(refused_cookie, 0);
    assert_eq!(
        outgoing.borrow_mut().pop_front().map(|(kind, _)| kind),
        Some(DH_MSG_CFG_GET)
    );
    assert_eq!(config.send_refused(), refused_cookie);
    assert!(update.request_refused(refused_cookie).is_empty());
    assert_eq!(update.version_cookie(), 0);

    assert_eq!(
        update.tick(8001, true, &mut config),
        vec![FirmwareUpdateEvent::VersionRequested]
    );
    let retried_cookie = update.version_cookie();
    assert_ne!(retried_cookie, 0);
    let mut answer = vec![0; 10];
    answer[0] = FIRMWARE_VERSION_FIELD;
    answer[2..4].copy_from_slice(&1107u16.to_le_bytes());
    assert!(config.received(DH_MSG_CFG_VALUE, &answer, 8002));
    let (cookie, answer) = answers.borrow_mut().pop_front().unwrap();
    assert_eq!(cookie, retried_cookie);
    assert!(matches!(
        update.answer(cookie, answer, 8002, &mut config).as_slice(),
        [FirmwareUpdateEvent::Finished {
            verdict: deskhop_helper::fw_push::FwVerdict::Updated,
            reported: 1107,
            expected_version: Some(1107),
        }]
    ));
    assert_eq!(update.phase(), deskhop_helper::fw_push::Phase::Idle);
}
