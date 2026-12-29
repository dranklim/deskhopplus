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
    assert_eq!(presence_state(CONNECTED, true, false), CONFIG_MODE);
    assert_eq!(presence_state(CONNECTED, false, false), CONNECTED);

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
    assert_eq!(release_row(), "DeskHopPlus Helper 1.22");
    assert_eq!(
        progress_row(2_200_000, 8_388_608),
        "Receiving 2.0 MB of 8.0 MB \u{2014} 26%"
    );
    assert_eq!(
        firmware_row(98_304, 262_144),
        "Sending firmware \u{2014} 37%, 96 of 256 KB"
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
