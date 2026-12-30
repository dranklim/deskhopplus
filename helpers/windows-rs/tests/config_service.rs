// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use std::cell::RefCell;
use std::rc::Rc;

use deskhop_helper::config_service::ConfigService;

#[derive(Debug, Default)]
struct Wire {
    open: bool,
    sent: Vec<(u8, Vec<u8>)>,
}

#[test]
fn a_read_is_sent_and_its_value_comes_back_to_it() {
    let wire = Rc::new(RefCell::new(Wire {
        open: true,
        sent: Vec::new(),
    }));
    let answers = Rc::new(RefCell::new(Vec::new()));
    let send_wire = Rc::clone(&wire);
    let answers_out = Rc::clone(&answers);
    let mut config = ConfigService::new(
        move |kind, body| {
            let mut wire = send_wire.borrow_mut();
            if !wire.open {
                return false;
            }
            wire.sent.push((kind, body.to_vec()));
            true
        },
        |_| {},
        move |cookie, answer| answers_out.borrow_mut().push((cookie, answer)),
    );

    let cookie = config.read(207, 0);
    assert_ne!(cookie, 0);
    {
        let wire = wire.borrow();
        assert_eq!(wire.sent.len(), 1);
        assert_eq!(wire.sent[0].0, 0x12);
        assert_eq!(wire.sent[0].1, [207]);
    }
    assert!(config.busy());

    let body = [207, 0, 2, 5, 1, 1, 0, 0, 0, 0];
    assert!(config.received(0x13, &body, 10));
    let answers = answers.borrow();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].0, cookie);
    assert!(answers[0].1.ok);
    assert_eq!(answers[0].1.value[1], 5);
    assert!(!config.busy());
}

#[test]
fn a_refusal_is_an_answer_too() {
    let wire = Rc::new(RefCell::new(Wire {
        open: true,
        sent: Vec::new(),
    }));
    let send_wire = Rc::clone(&wire);
    let mut config = ConfigService::new(
        move |kind, body| {
            let mut wire = send_wire.borrow_mut();
            if !wire.open {
                return false;
            }
            wire.sent.push((kind, body.to_vec()));
            true
        },
        |_| {},
        |_, _| {},
    );

    assert_ne!(config.write(17, &[5], 0), 0);
    {
        let wire = wire.borrow();
        assert_eq!(wire.sent.len(), 1);
        assert_eq!(wire.sent[0].0, 0x14);
        assert_eq!(
            wire.sent[0].1,
            [17, 5, 0, 0, 0, 0, 0, 0, 0],
            "the write did not zero-pad the eight-byte slot"
        );
    }

    assert!(config.received(0x15, &[17, 2], 5));
    assert!(!config.busy());
}

#[test]
fn an_answer_for_something_else_is_not_delivered() {
    let called = Rc::new(RefCell::new(0));
    let called_out = Rc::clone(&called);
    let mut config = ConfigService::new(
        |_, _| true,
        |_| {},
        move |_, _| *called_out.borrow_mut() += 1,
    );

    assert_ne!(config.read(207, 0), 0);
    let wrong_id = [208, 0, 9, 9, 9, 9, 9, 9, 9, 9];
    assert!(config.received(0x13, &wrong_id, 5));
    assert_eq!(*called.borrow(), 0);
    assert!(config.busy());

    assert!(config.received(0x15, &[207, 0], 6));
    assert_eq!(*called.borrow(), 0);
    assert!(config.busy());
}

#[test]
fn a_stale_value_logs_once_and_save_round_trips_through_its_status_answer() {
    let logs = Rc::new(RefCell::new(Vec::new()));
    let answers = Rc::new(RefCell::new(Vec::new()));
    let logs_out = Rc::clone(&logs);
    let answers_out = Rc::clone(&answers);
    let mut config = ConfigService::new(
        |_, _| true,
        move |line| logs_out.borrow_mut().push(line.to_owned()),
        move |cookie, answer| answers_out.borrow_mut().push((cookie, answer)),
    );

    assert_ne!(config.read(207, 0), 0);
    assert!(config.received(0x13, &[208, 0, 1, 0, 0, 0, 0, 0, 0, 0], 5));
    assert_eq!(
        logs.borrow().as_slice(),
        ["stale config value for field 208 ignored"],
        "one stale answer must produce one diagnostic"
    );
    config.session_ended();

    let save = config.save(1_000);
    assert_ne!(save, 0);
    assert!(config.received(0x17, &[2], 1_100));
    let answers = answers.borrow();
    assert_eq!(answers.last().map(|entry| entry.0), Some(save));
    assert_eq!(answers.last().map(|entry| entry.1.status), Some(2));
    assert!(!answers.last().unwrap().1.ok);
}

#[test]
fn only_one_request_is_in_flight() {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let sent_out = Rc::clone(&sent);
    let mut config = ConfigService::new(
        move |kind, body| {
            sent_out.borrow_mut().push((kind, body.to_vec()));
            true
        },
        |_| {},
        |_, _| {},
    );

    assert_ne!(config.read(1, 0), 0);
    assert_eq!(config.read(2, 0), 0);
    assert_eq!(config.save(0), 0);
    assert_eq!(config.service(1, 0), 0);
    assert_eq!(config.trace(1, 0, 0), 0);
    assert_eq!(config.image_begin(256, 0), 0);
    assert_eq!(config.image_finish(0), 0);
    assert_eq!(sent.borrow().len(), 1);
}

#[test]
fn a_request_window_ends_once_and_late_answers_are_not_delivered() {
    let answers = Rc::new(RefCell::new(Vec::new()));
    let answers_out = Rc::clone(&answers);
    let mut config = ConfigService::new(
        |_, _| true,
        |_| {},
        move |cookie, answer| answers_out.borrow_mut().push((cookie, answer)),
    );

    assert_ne!(config.read(207, 0), 0);
    config.tick(499);
    assert!(answers.borrow().is_empty());
    config.tick(500);
    {
        let answers = answers.borrow();
        assert_eq!(answers.len(), 1);
        assert!(!answers[0].1.ok);
    }
    assert!(!config.busy());

    config.tick(501);
    assert_eq!(answers.borrow().len(), 1);

    assert_ne!(config.read(207, 1000), 0);
    assert!(config.received(0x13, &[207, 0, 1, 0, 0, 0, 0, 0, 0, 0], 1010));
    assert_eq!(answers.borrow().len(), 2);
    assert!(answers.borrow()[1].1.ok);
}

#[test]
fn a_closed_session_refuses_and_ends_what_was_in_flight() {
    let open = Rc::new(RefCell::new(false));
    let open_out = Rc::clone(&open);
    let mut config = ConfigService::new(move |_, _| *open_out.borrow(), |_| {}, |_, _| {});
    assert_eq!(config.read(207, 0), 0);

    *open.borrow_mut() = true;
    let answers = Rc::new(RefCell::new(Vec::new()));
    let answers_out = Rc::clone(&answers);
    drop(config);
    let mut config = ConfigService::new(
        |_, _| true,
        |_| {},
        move |cookie, answer| answers_out.borrow_mut().push((cookie, answer)),
    );
    assert_ne!(config.read(207, 0), 0);
    config.session_ended();
    assert_eq!(answers.borrow().len(), 1);
    assert!(!answers.borrow()[0].1.ok);
    assert!(!config.busy());
}

#[test]
fn a_value_longer_than_the_wire_slot_is_refused() {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let sent_out = Rc::clone(&sent);
    let mut config = ConfigService::new(
        move |kind, body| {
            sent_out.borrow_mut().push((kind, body.to_vec()));
            true
        },
        |_| {},
        |_, _| {},
    );

    assert_eq!(config.write(207, &[0; 9], 0), 0);
    assert!(sent.borrow().is_empty());
    assert!(!config.busy());
}

#[test]
fn image_frames_carry_pages_and_report_the_board_offset() {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let answers = Rc::new(RefCell::new(Vec::new()));
    let sent_out = Rc::clone(&sent);
    let answers_out = Rc::clone(&answers);
    let mut config = ConfigService::new(
        move |kind, body| {
            sent_out.borrow_mut().push((kind, body.to_vec()));
            true
        },
        |_| {},
        move |cookie, answer| answers_out.borrow_mut().push((cookie, answer)),
    );

    let begin = config.image_begin(256 * 1024, 0);
    assert_ne!(begin, 0);
    assert_eq!(sent.borrow()[0].0, 0x1C);
    assert_eq!(sent.borrow()[0].1, [1, 0, 0, 4, 0]);

    assert!(config.received(0x1D, &[1, 0, 0, 0, 0, 0], 10));
    assert_eq!(ConfigService::image_kind_of(&answers.borrow()[0].1), 1);
    assert_eq!(ConfigService::image_offset_of(&answers.borrow()[0].1), 0);

    let page = [0xAB; 15 * 256];
    assert_ne!(config.image_data(0, &page, 20), 0);
    assert_eq!(sent.borrow()[1].0, 0x1C);
    assert_eq!(&sent.borrow()[1].1[..7], &[2, 0, 0, 0, 0, 0x00, 0x0F]);
    assert_eq!(&sent.borrow()[1].1[7..], &page);

    let answer_count = answers.borrow().len();
    assert!(config.received(0x1D, &[1, 0, 0, 0, 0, 0], 30));
    assert_eq!(answers.borrow().len(), answer_count);
    assert!(config.busy());

    assert!(config.received(0x1D, &[2, 0, 0, 0, 0, 0], 40));
    assert_eq!(answers.borrow().len(), answer_count + 1);
    assert_eq!(
        ConfigService::image_offset_of(&answers.borrow()[answer_count].1),
        0
    );
    assert!(!config.busy());

    assert_ne!(config.image_finish(50), 0);
    assert_eq!(sent.borrow()[2], (0x1C, vec![3]));
    assert!(config.received(0x1D, &[3, 0, 0, 0, 0, 6], 60));
    let last = &answers.borrow()[answer_count + 1].1;
    assert!(!last.ok);
    assert_eq!(last.status, 6);
}

#[test]
fn image_pages_must_be_whole_and_fit_one_frame() {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let sent_out = Rc::clone(&sent);
    let mut config = ConfigService::new(
        move |kind, body| {
            sent_out.borrow_mut().push((kind, body.to_vec()));
            true
        },
        |_| {},
        |_, _| {},
    );

    assert_eq!(config.image_data(0, &[0; 128], 0), 0);
    assert_eq!(config.image_data(0, &[0; 4096], 0), 0);
    assert!(sent.borrow().is_empty());
}

#[test]
fn service_requests_are_one_byte_commands_with_a_status_answer() {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let sent_out = Rc::clone(&sent);
    let mut config = ConfigService::new(
        move |kind, body| {
            sent_out.borrow_mut().push((kind, body.to_vec()));
            true
        },
        |_| {},
        |_, _| {},
    );

    assert_ne!(config.service(2, 0), 0);
    assert_eq!(sent.borrow()[0], (0x18, vec![2]));
    assert!(config.busy());
    assert!(config.received(0x19, &[0], 10));
    assert!(!config.busy());
}

#[test]
fn trace_answers_must_match_the_requested_record_and_keep_all_eight_bytes() {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let answers = Rc::new(RefCell::new(Vec::new()));
    let sent_out = Rc::clone(&sent);
    let answers_out = Rc::clone(&answers);
    let mut config = ConfigService::new(
        move |kind, body| {
            sent_out.borrow_mut().push((kind, body.to_vec()));
            true
        },
        |_| {},
        move |cookie, answer| answers_out.borrow_mut().push((cookie, answer)),
    );

    assert_ne!(config.trace(3, 1, 0), 0);
    assert_eq!(sent.borrow()[0], (0x1A, vec![3, 1]));

    assert!(config.received(0x1B, &[2, 1, 1, 2, 3, 4, 5, 6], 10));
    assert!(answers.borrow().is_empty());
    assert!(config.busy());

    assert!(config.received(0x1B, &[3, 1, 1, 2, 3, 4, 5, 6], 20));
    assert_eq!(answers.borrow().len(), 1);
    assert!(answers.borrow()[0].1.ok);
    assert_eq!(answers.borrow()[0].1.value, [3, 1, 1, 2, 3, 4, 5, 6]);
    assert!(!config.busy());
}

#[test]
fn every_request_kind_reports_a_refused_send_without_arming_a_deadline() {
    let logs = Rc::new(RefCell::new(Vec::new()));
    let logs_out = Rc::clone(&logs);
    let mut config = ConfigService::new(
        |_, _| false,
        move |line| logs_out.borrow_mut().push(line.to_owned()),
        |_, _| panic!("a refused send must not complete a request"),
    );

    assert_eq!(config.read(1, 0), 0);
    assert_eq!(config.write(2, &[3], 0), 0);
    assert_eq!(config.save(0), 0);
    assert_eq!(config.service(4, 0), 0);
    assert_eq!(config.trace(5, 1, 0), 0);
    assert_eq!(config.image_begin(256, 0), 0);
    assert_eq!(config.image_data(0, &[0; 256], 0), 0);
    assert_eq!(config.image_finish(0), 0);
    assert!(!config.busy());
    assert_eq!(
        logs.borrow().as_slice(),
        [
            "config read could not be sent: field 1",
            "config write could not be sent: field 2",
            "config save could not be sent",
            "config service could not be sent: 4",
            "config trace could not be sent: record 5",
            "firmware image begin could not be sent",
            "firmware image page could not be sent: offset 0",
            "firmware image finish could not be sent",
        ]
    );
}

#[test]
fn malformed_and_stale_config_frames_are_consumed_without_completing_a_request() {
    let logs = Rc::new(RefCell::new(Vec::new()));
    let logs_out = Rc::clone(&logs);
    let mut config = ConfigService::new(
        |_, _| true,
        move |line| logs_out.borrow_mut().push(line.to_owned()),
        |_, _| panic!("a stale frame must never complete a request"),
    );

    assert!(config.received(0x13, &[], 0));
    assert!(config.received(0x15, &[], 0));
    assert!(config.received(0x17, &[], 0));
    assert!(config.received(0x19, &[], 0));
    assert!(config.received(0x1b, &[], 0));
    assert!(config.received(0x1d, &[], 0));
    assert!(!config.received(0xff, &[], 0));

    assert!(config.received(0x13, &[9, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0));
    assert!(config.received(0x15, &[9, 0], 0));
    assert!(config.received(0x17, &[0], 0));
    assert!(config.received(0x19, &[0], 0));
    assert!(config.received(0x1b, &[9, 0, 0, 0, 0, 0, 0, 0], 0));
    assert!(config.received(0x1d, &[9, 0, 0, 0, 0, 0], 0));

    assert_eq!(
        logs.borrow().as_slice(),
        [
            "stale config value for field 9 ignored",
            "stale config write ack for field 9 ignored",
            "stale config save ack ignored",
            "stale config service ack ignored",
            "stale config trace answer ignored",
            "stale firmware image ack for kind 9 ignored",
        ]
    );
    assert!(!config.busy());
}

#[test]
fn image_reply_kinds_and_malformed_answers_do_not_complete_the_wrong_request() {
    let answers = Rc::new(RefCell::new(Vec::new()));
    let answers_out = Rc::clone(&answers);
    let mut config = ConfigService::new(
        |_, _| true,
        |_| {},
        move |cookie, answer| answers_out.borrow_mut().push((cookie, answer)),
    );

    assert_ne!(config.image_begin(256, 0), 0);
    assert!(config.received(0x1d, &[1, 0, 0], 1));
    assert!(config.received(0x1d, &[2, 0, 0, 0, 0, 0], 2));
    assert!(answers.borrow().is_empty());
    assert!(config.busy());

    assert!(config.received(0x1d, &[1, 0, 0, 0, 0, 0], 3));
    assert_eq!(answers.borrow().len(), 1);
    assert_eq!(answers.borrow()[0].1.status, 0);
    assert!(!config.busy());
}
