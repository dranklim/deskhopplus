// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::core::{self, DH_MSG_DEVICE_HEARTBEAT};
use deskhop_helper::session::{Identity, SessionOutput, SessionState};
use deskhop_helper::simulator::{FakeBoard, FakeWindows, SimulatedPair};

#[test]
fn a_new_helper_discovers_the_board_and_requests_every_channel() {
    let mut windows = FakeWindows::default();
    let mut session = windows.session();

    let outputs = FakeWindows::board_appears(&mut session);

    assert!(
        outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::OpenChannels)),
        "expected the core to ask the transport to acquire every channel; got {outputs:?}"
    );
}

#[test]
fn partial_channel_acquisition_releases_the_partial_hold_and_retries() {
    let mut windows = FakeWindows::default();
    let mut session = windows.session();
    FakeWindows::board_appears(&mut session);

    let outputs = session.acquisition_refused(1, 2, 10);

    assert!(
        outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::CloseChannels))
    );
    assert!(outputs.iter().any(|output| {
        matches!(
            output,
            SessionOutput::Note {
                code: 6,
                a: 1,
                b: 2
            }
        )
    }));
    assert!(
        outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Retry(250)))
    );
}

#[test]
fn acquiring_every_channel_sends_a_windows_release_hello() {
    let mut windows = FakeWindows::default();
    let mut session = windows.paired_session();
    FakeWindows::board_appears(&mut session);

    let outputs = session.channels_acquired(2, 10);
    let frame = outputs
        .iter()
        .find_map(|output| match output {
            SessionOutput::Send(bytes) => Some(bytes),
            _ => None,
        })
        .expect("a paired helper must send HELLO after taking every channel");

    assert_eq!(frame[0], 0x01, "frame type is HELLO");
    assert_eq!(frame[1], 0x00, "frame flags are clear");
    assert_eq!(u16::from_le_bytes([frame[2], frame[3]]), 63);
    assert_eq!(u16::from_le_bytes([frame[28], frame[29]]), 8);
    assert_eq!(frame[30], 2, "helper identifies itself as Windows");
    assert_eq!(frame[31], 0, "helper identifies itself as a release build");
    assert_eq!(frame[32], 2, "normal mode requests both channels");
    assert_eq!(u16::from_le_bytes([frame[33], frame[34]]), 1024);
    assert_eq!(&frame[43..51], &[0x22; 8]);
}

#[test]
fn a_new_session_starts_quiet_with_both_clipboard_directions_allowed() {
    let mut windows = FakeWindows::default();
    let session = windows.session();

    assert_eq!(session.state(), SessionState::Quiet);
    assert!(!session.have_negotiated());
    assert!(!session.can_send_bulk());
    assert!(session.may_send_clip());
    assert!(session.may_receive_clip());
    assert_eq!(session.clip_cap_mb(), 10);
    assert_eq!(session.device_drops(), None);
}

#[test]
fn a_board_accepts_hello_and_the_helper_reaches_connected() {
    let mut windows = FakeWindows::default();
    let mut session = windows.paired_session();
    let mut board = FakeBoard::registered(&windows, [0x33; 32]);
    FakeWindows::board_appears(&mut session);
    let outputs = session.channels_acquired(2, 10);
    let hello = outputs
        .into_iter()
        .find_map(|output| match output {
            SessionOutput::Send(frame) => Some(frame),
            _ => None,
        })
        .expect("expected HELLO");

    let reports = board.receive_frame(&hello, 10);
    for report in reports {
        session.received(0, &report, 10);
    }

    assert_eq!(session.state(), SessionState::Connected);
    assert!(session.have_negotiated());
    assert_eq!(
        session.negotiated().map(|value| value.channel_count),
        Some(2)
    );
    assert_eq!(
        session.negotiated().map(|value| value.max_chunk),
        Some(1024)
    );
    assert!(session.can_send_bulk());
    assert!(board.is_present());
}

#[test]
fn a_silent_link_drops_and_reconnects_without_restarting_the_helper() {
    let mut pair = SimulatedPair::new();
    pair.acquire(0);
    assert_eq!(pair.session().state(), SessionState::Connected);

    let timed_out = pair.tick(3_000);
    assert!(!pair.session().can_send_bulk());
    assert!(
        timed_out
            .iter()
            .any(|output| matches!(output, SessionOutput::CloseChannels)),
        "a liveness timeout must release the channels: {timed_out:?}"
    );

    pair.acquire(3_000);
    assert_eq!(pair.session().state(), SessionState::Connected);
    assert!(pair.session().can_send_bulk());
}

#[test]
fn a_production_identity_uses_its_private_key_for_the_session_ecdh() {
    let helper_private = [1u8; 32];
    let board_private = [2u8; 32];
    let mut helper_public = [0u8; 64];
    let mut board_public = [0u8; 64];
    let mut key_id = [0u8; 8];
    let mut shared = [0u8; 32];
    unsafe {
        assert!(core::dh_p256_public_from_private(
            helper_private.as_ptr(),
            helper_public.as_mut_ptr()
        ));
        assert!(core::dh_p256_public_from_private(
            board_private.as_ptr(),
            board_public.as_mut_ptr()
        ));
        core::dh_p256_key_id(helper_public.as_ptr(), key_id.as_mut_ptr());
        assert!(core::dh_p256_ecdh(
            board_private.as_ptr(),
            helper_public.as_ptr(),
            shared.as_mut_ptr()
        ));
    }

    let identity = Identity::from_private_key(helper_public, key_id, helper_private);
    let mut pair = SimulatedPair::from_identity(identity, board_public, key_id, shared);
    pair.acquire(0);

    assert_eq!(pair.session().state(), SessionState::Connected);
}

#[test]
fn a_dropped_report_resynchronizes_on_the_next_frame_without_dropping_the_session() {
    let mut pair = SimulatedPair::new();
    pair.acquire(0);

    let reports = pair
        .board_mut()
        .emit_frame(DH_MSG_DEVICE_HEARTBEAT, &[0x5A; 256], 100);
    assert!(reports.len() > 3);
    let mut damaged = reports;
    damaged.remove(1);
    let mut outputs = pair.receive_reports(&damaged, 100);
    outputs.extend(pair.emit_board_frame(DH_MSG_DEVICE_HEARTBEAT, &[], 200));

    assert!(
        !outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::CloseChannels))
    );
    assert_eq!(pair.session().state(), SessionState::Connected);
}

#[test]
fn reordered_reports_do_not_overtake_the_session_as_healthy_frames() {
    let mut pair = SimulatedPair::new();
    pair.acquire(0);

    let mut reports = pair
        .board_mut()
        .emit_frame(DH_MSG_DEVICE_HEARTBEAT, &[0x6B; 512], 100);
    reports.reverse();
    let mut outputs = pair.receive_reports(&reports, 100);
    outputs.extend(pair.emit_board_frame(DH_MSG_DEVICE_HEARTBEAT, &[], 200));

    assert!(
        !outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::CloseChannels))
    );
    assert_eq!(pair.session().state(), SessionState::Connected);
}

#[test]
fn a_replayed_authenticated_frame_is_ignored_without_ending_the_session() {
    let mut pair = SimulatedPair::new();
    pair.acquire(0);

    let reports = pair
        .board_mut()
        .emit_frame(DH_MSG_DEVICE_HEARTBEAT, &[], 100);
    let first = pair.receive_reports(&reports, 100);
    let replay = pair.receive_reports(&reports, 200);

    assert!(
        !first
            .iter()
            .chain(&replay)
            .any(|output| matches!(output, SessionOutput::CloseChannels))
    );
    assert_eq!(pair.session().state(), SessionState::Connected);
}

#[test]
fn a_corrupted_tag_drops_the_session_and_a_clean_reconnect_recovers() {
    let mut pair = SimulatedPair::new();
    pair.acquire(0);

    let mut reports = pair
        .board_mut()
        .emit_frame(DH_MSG_DEVICE_HEARTBEAT, &[], 100);
    reports[0][13] ^= 0x80;
    let outputs = pair.receive_reports(&reports, 100);

    assert!(
        outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::CloseChannels))
    );
    assert!(!pair.session().can_send_bulk());

    pair.reconnect(200);
    assert_eq!(pair.session().state(), SessionState::Connected);
}

#[test]
fn a_malformed_report_drops_the_session_and_accepts_a_reconnect() {
    let mut pair = SimulatedPair::new();
    pair.acquire(0);

    let mut malformed = [0; core::DH_REPORT_SIZE];
    malformed[0] = core::DH_REPORT_FRAME_START;
    malformed[1] = 0xFF;
    let outputs = pair.receive_reports(&[malformed], 100);
    assert!(
        outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::CloseChannels))
    );
    assert!(!pair.session().can_send_bulk());

    pair.reconnect(200);
    assert_eq!(pair.session().state(), SessionState::Connected);
}
