// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::words::{
    Look, firmware_row, look, note_line, peer_row, presence_state, progress_row, release_row,
    session_edge_presence, size_text, state_is_known, state_message, state_names_a_remedy, tooltip,
    version_text,
};

const QUIET: u8 = 0;
const CONNECTED: u8 = 1;
const RECONNECTING: u8 = 2;
const NOT_PAIRED: u8 = 3;
const CONFIG_MODE: u8 = 4;
const ABSENT: u8 = 5;
const INCOMPATIBLE: u8 = 6;
const LISTENER: u8 = 7;
const IDENTITY_CHANGED: u8 = 8;
const CONNECTED_CONFIG: u8 = 9;

#[test]
fn config_mode_presence_is_reasserted_at_live_session_edges() {
    assert_eq!(presence_state(CONNECTED_CONFIG, true, false), CONFIG_MODE);
    assert_eq!(presence_state(CONNECTED_CONFIG, false, false), ABSENT);
    assert_eq!(presence_state(CONNECTED_CONFIG, false, true), CONNECTED);
    assert_eq!(
        presence_state(CONNECTED_CONFIG, true, true),
        CONNECTED_CONFIG
    );
    assert_eq!(presence_state(CONNECTED, true, false), CONFIG_MODE);
    assert_eq!(presence_state(CONNECTED, false, false), CONNECTED);
    assert_eq!(presence_state(CONNECTED, true, true), CONNECTED_CONFIG);

    assert_eq!(
        session_edge_presence(CONNECTED_CONFIG, true, true, false),
        Some(CONFIG_MODE)
    );
    assert_eq!(
        session_edge_presence(CONNECTED_CONFIG, false, true, false),
        Some(ABSENT)
    );
    assert_eq!(
        session_edge_presence(CONNECTED, true, true, false),
        Some(CONFIG_MODE)
    );
    assert_eq!(session_edge_presence(CONNECTED, false, true, false), None);
    assert_eq!(
        session_edge_presence(CONNECTED_CONFIG, true, false, true),
        Some(CONNECTED_CONFIG)
    );
    assert_eq!(
        session_edge_presence(CONNECTED_CONFIG, false, false, true),
        Some(CONNECTED)
    );
    assert_eq!(
        session_edge_presence(CONNECTED_CONFIG, true, false, false),
        None
    );
    assert_eq!(session_edge_presence(RECONNECTING, true, true, false), None);
}

#[test]
fn looks_tooltips_and_remedies_follow_the_presence_priority() {
    assert_eq!(look(CONNECTED, false), Look::Paired);
    assert_eq!(look(QUIET, false), Look::Off);
    assert_eq!(look(ABSENT, false), Look::Off);
    assert_eq!(look(CONFIG_MODE, false), Look::Off);
    assert_eq!(look(NOT_PAIRED, false), Look::Attention);
    assert_eq!(look(INCOMPATIBLE, false), Look::Attention);
    assert_eq!(look(LISTENER, false), Look::Attention);
    assert_eq!(look(IDENTITY_CHANGED, false), Look::Attention);
    assert_eq!(look(RECONNECTING, false), Look::Attention);
    assert_eq!(look(CONNECTED, true), Look::Attention);
    assert_eq!(look(QUIET, true), Look::Attention);

    assert_eq!(
        tooltip(CONNECTED, "", 0, 0, false, "", ""),
        "DeskHopPlus \u{2014} Connected and paired"
    );
    assert_eq!(
        tooltip(QUIET, "", 0, 0, false, "", ""),
        "DeskHopPlus \u{2014} Looking for the device"
    );
    assert_eq!(
        tooltip(CONNECTED, "", 2_200_000, 8_388_608, false, "", ""),
        "DeskHopPlus \u{2014} Receiving 2.0 MB of 8.0 MB \u{2014} 26%"
    );
    assert_eq!(
        tooltip(CONNECTED, "", 0, 0, true, "", ""),
        "DeskHopPlus \u{2014} Sending"
    );
    assert_eq!(
        tooltip(CONNECTED, "", 4096, 8192, true, "", ""),
        "DeskHopPlus \u{2014} Receiving 4 KB of 8 KB \u{2014} 50%"
    );
    assert_eq!(
        tooltip(
            CONNECTED,
            "photo.jpg \u{2014} 1.0 MB, about 5 seconds.",
            4096,
            8192,
            true,
            "",
            ""
        ),
        "DeskHopPlus \u{2014} Files offered: photo.jpg \u{2014} 1.0 MB, about 5 seconds."
    );
    assert_eq!(
        tooltip(CONNECTED, "", 0, 0, false, "Other computer connected", ""),
        "DeskHopPlus \u{2014} Connected and paired\nOther computer connected"
    );

    for state in [NOT_PAIRED, LISTENER, INCOMPATIBLE, IDENTITY_CHANGED] {
        assert!(state_names_a_remedy(state));
    }
    for state in [QUIET, CONNECTED, RECONNECTING, CONFIG_MODE, ABSENT] {
        assert!(!state_names_a_remedy(state));
    }
    assert!(state_is_known(QUIET));
    assert!(!state_is_known(200));
    assert_eq!(state_message(200), "");
}

#[test]
fn progress_versions_sizes_and_peer_status_keep_the_shared_spelling() {
    assert_eq!(release_row(), "DeskHopPlus Helper 1.23");
    assert_eq!(
        progress_row(2_200_000, 8_388_608),
        "Receiving 2.0 MB of 8.0 MB \u{2014} 26%"
    );
    assert_eq!(
        firmware_row(98_304, 262_144),
        "Sending firmware \u{2014} 37%, 96 of 256 KB"
    );
    assert_eq!(
        firmware_row(0, 0),
        "Sending firmware \u{2014} 0%, 0 of 0 KB",
        "an empty firmware progress value has the same wording as the C++ helper"
    );
    assert_eq!(version_text(1106), "v1.6 (1106)");
    assert_eq!(version_text(0), "unknown");
    assert_eq!(version_text(99), "unknown");
    assert_eq!(size_text(999), "999 bytes");
    assert_eq!(size_text(1536), "1 KB");
    assert_eq!(size_text(1_572_864), "1.5 MB");

    assert_eq!(peer_row(CONNECTED, Some(true)), "Other computer connected");
    assert_eq!(
        peer_row(LISTENER, Some(false)),
        "Other computer not connected"
    );
    assert_eq!(peer_row(ABSENT, Some(true)), "");
    assert_eq!(peer_row(CONNECTED, None), "");
}

#[test]
fn note_wording_preserves_every_numeric_parameter() {
    assert_eq!(
        note_line(6, 2, 3, ""),
        "released 2 of 3 channels: a partial acquisition is not a session"
    );
    assert_eq!(
        note_line(18, 7, 8, ""),
        "device speaks protocol version 7, this helper speaks 8"
    );
    assert_eq!(
        note_line(26, 4, 10_000, ""),
        "listener detected: 4 refused frames in 10000ms"
    );
    assert_eq!(
        note_line(29, 0, 0, "device is gone"),
        "transport failed: device is gone"
    );
    assert_eq!(note_line(29, 0, 0, ""), "transport failed: no reason given");
    assert_eq!(
        note_line(31, 1, 32, ""),
        "the board's clipboard policy: may send, may not receive, size cap 32 MB"
    );
    assert_eq!(
        note_line(25, 1, 0, ""),
        "the device ended the session: liveness timeout; this helper got 0 frame(s) out over that window"
    );
    assert_eq!(note_line(200, 7, 9, ""), "note 200 (7, 9)");
}

#[test]
fn every_presence_state_has_the_cpp_helpers_exact_words_and_look() {
    let expected = [
        (QUIET, "", Look::Off),
        (CONNECTED, "Connected and paired", Look::Paired),
        (
            RECONNECTING,
            "Reconnecting repeatedly \u{2014} check the cable, and that the helper is up to date",
            Look::Attention,
        ),
        (
            NOT_PAIRED,
            "Not paired \u{2014} press the Pair chord (Left Ctrl + Right Shift + P)",
            Look::Attention,
        ),
        (CONFIG_MODE, "Device in config mode", Look::Off),
        (ABSENT, "Device not connected", Look::Off),
        (
            INCOMPATIBLE,
            "Helper version does not match the device \u{2014} file transfers are refused",
            Look::Attention,
        ),
        (
            LISTENER,
            "Another program is writing to the device channel \u{2014} find and stop it, and do not press the pair chord while it is running",
            Look::Attention,
        ),
        (
            IDENTITY_CHANGED,
            "Device identity changed \u{2014} if you re-flashed it, remove the pinned board key",
            Look::Attention,
        ),
        (
            CONNECTED_CONFIG,
            "Connected and paired \u{2014} config mode",
            Look::Paired,
        ),
    ];

    for (state, message, appearance) in expected {
        assert_eq!(state_message(state), message);
        assert!(state_is_known(state));
        assert_eq!(look(state, false), appearance);
    }
    assert_eq!(presence_state(QUIET, true, true), QUIET);
}

#[test]
fn every_protocol_note_uses_the_cpp_helpers_exact_sentence() {
    let expected = [
        (0, 0, 0, "", "note with no code"),
        (
            1,
            0x30,
            0,
            "",
            "ignoring a clip_offer that arrived outside a session",
        ),
        (
            2,
            0x3a,
            0,
            "",
            "ignoring a clip_received with the wrong correlation value",
        ),
        (
            3,
            0xff,
            0,
            "",
            "ignoring a frame of type 0xff that could not be decoded",
        ),
        (
            4,
            7,
            0,
            "",
            "the hello could not be encoded (frame result 7)",
        ),
        (
            5,
            0,
            0,
            "",
            "asking to be paired: the handshake is not completing",
        ),
        (
            7,
            0,
            0,
            "",
            "every channel refused \u{2014} the open failure above says whether another program holds it or the device has gone; retrying either way",
        ),
        (
            8,
            5,
            0,
            "",
            "protocol error on the channel (frame result 5)",
        ),
        (9, 0x20, 0, "", "dropping a place with no session key"),
        (
            10,
            0x32,
            0,
            "",
            "a device\u{2192}helper clip_chunk failed its tag",
        ),
        (
            11,
            0x01,
            0,
            "",
            "dropping a hello with a counter already seen",
        ),
        (12, 0x21, 9, "", "dropping a pos_query (auth result 9)"),
        (13, 0, 0, "", "received a hello_ack but have no board key"),
        (14, 0, 0, "", "received a hello_ack with no stored nonce"),
        (
            15,
            8,
            0,
            "",
            "a hello_ack of 8 bytes is too short to carry a board nonce",
        ),
        (
            16,
            0,
            0,
            "",
            "could not derive a key against the board's \u{2014} this helper's stored key would not agree, or the pinned board key is not a point on the curve",
        ),
        (
            17,
            0,
            0,
            "",
            "device is a development build: channel authentication is compiled out",
        ),
        (
            19,
            0,
            0,
            "",
            "the board granted pairing under a different identity key \u{2014} re-flashed, wiped past its identity sector, or swapped",
        ),
        (20, 0, 0, "", "paired by the device"),
        (21, 0, 0, "", "pairing refused: no window open"),
        (
            21,
            1,
            0,
            "",
            "pairing refused: board already has a registration",
        ),
        (21, 9, 0, "", "pairing refused: reason 9"),
        (22, 0, 0, "", "device heartbeat: first beat of the session"),
        (23, 1_250, 0, "", "device heartbeat resumed after 1.2s"),
        (24, 5_000, 0, "", "device heartbeat quiet for 5.0s"),
        (
            25,
            0,
            0,
            "",
            "the device ended the session: unspecified; this helper got 0 frame(s) out over that window",
        ),
        (
            25,
            2,
            0,
            "",
            "the device ended the session: protocol error; this helper got 0 frame(s) out over that window",
        ),
        (
            25,
            3,
            0,
            "",
            "the device ended the session: this helper is not paired; this helper got 0 frame(s) out over that window",
        ),
        (
            25,
            4,
            0,
            "",
            "the device ended the session: the board lost a report, so the stream had a gap in it; this helper got 0 frame(s) out over that window",
        ),
        (
            25,
            99,
            0,
            "",
            "the device ended the session: reason 99; this helper got 0 frame(s) out over that window",
        ),
        (27, 2_000, 0, "", "no hello_ack within 2.0s"),
        (28, 3_000, 0, "", "nothing from the device in 3.0s"),
        (
            30,
            5,
            30_000,
            "",
            "the last 5 reconnections came inside 30.0s",
        ),
        (
            30,
            5,
            120_000,
            "",
            "the last 5 reconnections came inside 2.0 min",
        ),
        (
            31,
            0,
            32,
            "",
            "the board's clipboard policy: may not send, may not receive, size cap 32 MB",
        ),
        (
            31,
            2,
            32,
            "",
            "the board's clipboard policy: may not send, may receive, size cap 32 MB",
        ),
        (
            32,
            7,
            2,
            "",
            "this helper has written 7 frame(s) since boot, 2 refused by the transport",
        ),
        (
            33,
            7,
            2,
            "",
            "at the end the board had accepted 7 frame(s) from 2 report(s)",
        ),
        (34, 44, 0, "", "the board says it heard nothing for 44ms"),
        (
            35,
            7,
            2,
            "",
            "the board built 7 frame(s) for this helper; 2 never arrived",
        ),
        (
            36,
            3,
            0,
            "",
            "a report from the board went missing; the reader resynced (3 report(s) or partial frame(s) discarded this session)",
        ),
        (
            37,
            4,
            2,
            "",
            "the board's inbound lost 4 report(s) and 2 peer frame(s)",
        ),
        (
            38,
            6,
            100,
            "",
            "in the 100ms before that the board's USB took 6 report(s)",
        ),
        (
            39,
            0x32,
            0,
            "",
            "a device\u{2192}helper clip_chunk failed its tag; asking for it again rather than dropping the connection",
        ),
    ];

    for (code, a, b, transport, wording) in expected {
        assert_eq!(note_line(code, a, b, transport), wording);
    }
}

#[test]
fn every_wire_frame_type_has_the_protocol_name_and_unknown_types_keep_their_byte() {
    let names = [
        (0x01, "hello"),
        (0x02, "hello_ack"),
        (0x03, "listener_alert"),
        (0x04, "clip_policy"),
        (0x05, "heartbeat"),
        (0x06, "device_heartbeat"),
        (0x07, "session_end"),
        (0x08, "pair_request"),
        (0x09, "pair_grant"),
        (0x0a, "pair_refused"),
        (0x0b, "hello_refused"),
        (0x10, "device_drops"),
        (0x11, "host_sleep"),
        (0x12, "cfg_get"),
        (0x13, "cfg_value"),
        (0x14, "cfg_set"),
        (0x15, "cfg_set_ack"),
        (0x16, "cfg_save"),
        (0x17, "cfg_save_ack"),
        (0x18, "cfg_service"),
        (0x19, "cfg_service_ack"),
        (0x1a, "cfg_trace"),
        (0x1b, "cfg_trace_ack"),
        (0x1c, "cfg_image"),
        (0x1d, "cfg_image_ack"),
        (0x20, "place"),
        (0x21, "pos_query"),
        (0x22, "pos_response"),
        (0x23, "arrival"),
        (0x24, "peer_helper"),
        (0x25, "place_refused"),
        (0x30, "clip_offer"),
        (0x31, "clip_request"),
        (0x32, "clip_chunk"),
        (0x33, "clip_done"),
        (0x34, "clip_cancel"),
        (0x35, "clip_retransmit"),
        (0x36, "clip_credit"),
        (0x37, "seal_offer"),
        (0x38, "seal_accept"),
        (0x39, "seal_stale"),
        (0x3a, "clip_received"),
    ];
    for (kind, name) in names {
        assert_eq!(
            note_line(1, kind, 0, ""),
            format!("ignoring a {name} that arrived outside a session")
        );
    }
    assert_eq!(
        note_line(1, 0x1ff, 0, ""),
        "ignoring a frame of type 0xff that arrived outside a session"
    );
}

#[test]
fn firmware_text_has_priority_over_receive_progress_but_not_a_user_question() {
    let firmware = firmware_row(98_304, 262_144);
    assert_eq!(
        tooltip(CONNECTED, "", 4096, 8192, false, "", &firmware),
        "DeskHopPlus \u{2014} Sending firmware \u{2014} 37%, 96 of 256 KB"
    );
    assert_eq!(
        tooltip(
            CONNECTED,
            "photo.jpg \u{2014} 1.0 MB, about 5 seconds.",
            0,
            0,
            false,
            "",
            &firmware
        ),
        "DeskHopPlus \u{2014} Files offered: photo.jpg \u{2014} 1.0 MB, about 5 seconds."
    );
}
