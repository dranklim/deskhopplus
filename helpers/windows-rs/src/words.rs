// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! User-facing wording for core states, notes, presence, and transfer progress.

use crate::core::{
    DH_CLIP_MAY_RECEIVE, DH_CLIP_MAY_SEND, DH_HELPER_STATE_COUNT, DH_MSG_ARRIVAL, DH_MSG_CFG_GET,
    DH_MSG_CFG_IMAGE, DH_MSG_CFG_IMAGE_ACK, DH_MSG_CFG_SAVE, DH_MSG_CFG_SAVE_ACK,
    DH_MSG_CFG_SERVICE, DH_MSG_CFG_SERVICE_ACK, DH_MSG_CFG_SET, DH_MSG_CFG_SET_ACK,
    DH_MSG_CFG_TRACE, DH_MSG_CFG_TRACE_ACK, DH_MSG_CFG_VALUE, DH_MSG_CLIP_CANCEL,
    DH_MSG_CLIP_CHUNK, DH_MSG_CLIP_CREDIT, DH_MSG_CLIP_DONE, DH_MSG_CLIP_OFFER,
    DH_MSG_CLIP_RECEIVED, DH_MSG_CLIP_REQUEST, DH_MSG_CLIP_RETRANSMIT, DH_MSG_PLACE,
    DH_MSG_PLACE_REFUSED, DH_MSG_POS_QUERY, DH_MSG_POS_RESPONSE, DH_MSG_SEAL_ACCEPT,
    DH_MSG_SEAL_OFFER, DH_MSG_SEAL_STALE, helper_version_major, helper_version_minor,
};

pub const HELPER_QUIET: u8 = 0;
pub const HELPER_CONNECTED: u8 = 1;
pub const HELPER_RECONNECTING_REPEATEDLY: u8 = 2;
pub const HELPER_NOT_PAIRED: u8 = 3;
pub const HELPER_DEVICE_IN_CONFIG_MODE: u8 = 4;
pub const HELPER_DEVICE_ABSENT: u8 = 5;
pub const HELPER_VERSION_INCOMPATIBLE: u8 = 6;
pub const HELPER_LISTENER_DETECTED: u8 = 7;
pub const HELPER_BOARD_IDENTITY_CHANGED: u8 = 8;
pub const HELPER_CONNECTED_CONFIG_MODE: u8 = 9;

const HELLO: u8 = 0x01;
const HELLO_ACK: u8 = 0x02;
const LISTENER_ALERT: u8 = 0x03;
const CLIP_POLICY: u8 = 0x04;
const HEARTBEAT: u8 = 0x05;
const DEVICE_HEARTBEAT: u8 = 0x06;
const SESSION_END: u8 = 0x07;
const PAIR_REQUEST: u8 = 0x08;
const PAIR_GRANT: u8 = 0x09;
const PAIR_REFUSED: u8 = 0x0A;
const HELLO_REFUSED: u8 = 0x0B;
const DEVICE_DROPS: u8 = 0x10;
const HOST_SLEEP: u8 = 0x11;
const PEER_HELPER: u8 = 0x24;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Look {
    Paired,
    Off,
    Attention,
}

pub fn presence_state(state: u8, config_present: bool, live: bool) -> u8 {
    if state == HELPER_CONNECTED_CONFIG_MODE {
        return if live {
            if config_present {
                HELPER_CONNECTED_CONFIG_MODE
            } else {
                HELPER_CONNECTED
            }
        } else if config_present {
            HELPER_DEVICE_IN_CONFIG_MODE
        } else {
            HELPER_DEVICE_ABSENT
        };
    }
    if state == HELPER_CONNECTED && config_present {
        return if live {
            HELPER_CONNECTED_CONFIG_MODE
        } else {
            HELPER_DEVICE_IN_CONFIG_MODE
        };
    }
    state
}

pub fn session_edge_presence(
    state: u8,
    config_present: bool,
    was_live: bool,
    live: bool,
) -> Option<u8> {
    if was_live == live
        || (state != HELPER_CONNECTED_CONFIG_MODE
            && !(state == HELPER_CONNECTED && config_present && !live))
    {
        return None;
    }
    Some(presence_state(state, config_present, live))
}

pub fn release_row() -> String {
    format!(
        "DeskHopPlus Helper {}.{}",
        helper_version_major(),
        helper_version_minor()
    )
}

pub fn state_message(state: u8) -> &'static str {
    match state {
        HELPER_QUIET => "",
        HELPER_CONNECTED => "Connected and paired",
        HELPER_CONNECTED_CONFIG_MODE => "Connected and paired \u{2014} config mode",
        HELPER_RECONNECTING_REPEATEDLY => {
            "Reconnecting repeatedly \u{2014} check the cable, and that the helper is up to date"
        }
        HELPER_NOT_PAIRED => {
            "Not paired \u{2014} press the Pair chord (Left Ctrl + Right Shift + P)"
        }
        HELPER_DEVICE_IN_CONFIG_MODE => "Device in config mode",
        HELPER_DEVICE_ABSENT => "Device not connected",
        HELPER_VERSION_INCOMPATIBLE => {
            "Helper version does not match the device \u{2014} file transfers are refused"
        }
        HELPER_LISTENER_DETECTED => {
            "Another program is writing to the device channel \u{2014} find and stop it, and do not press the pair chord while it is running"
        }
        HELPER_BOARD_IDENTITY_CHANGED => {
            "Device identity changed \u{2014} if you re-flashed it, remove the pinned board key"
        }
        _ => "",
    }
}

pub fn state_is_known(state: u8) -> bool {
    state == HELPER_QUIET || !state_message(state).is_empty()
}

pub fn state_names_a_remedy(state: u8) -> bool {
    matches!(
        state,
        HELPER_NOT_PAIRED
            | HELPER_LISTENER_DETECTED
            | HELPER_VERSION_INCOMPATIBLE
            | HELPER_BOARD_IDENTITY_CHANGED
    )
}

pub fn look(state: u8, question_waiting: bool) -> Look {
    if question_waiting {
        return Look::Attention;
    }
    match state {
        HELPER_CONNECTED | HELPER_CONNECTED_CONFIG_MODE => Look::Paired,
        HELPER_RECONNECTING_REPEATEDLY
        | HELPER_NOT_PAIRED
        | HELPER_VERSION_INCOMPATIBLE
        | HELPER_LISTENER_DETECTED
        | HELPER_BOARD_IDENTITY_CHANGED => Look::Attention,
        _ => Look::Off,
    }
}

pub fn progress_row(received: u64, total: u64) -> String {
    assert_ne!(total, 0, "progress needs a non-zero total");
    format!(
        "Receiving {} of {} \u{2014} {}%",
        size_text(received),
        size_text(total),
        received * 100 / total
    )
}

pub fn firmware_row(sent: u32, total: u32) -> String {
    assert_ne!(total, 0, "firmware progress needs a non-zero total");
    format!(
        "Sending firmware \u{2014} {}%, {} of {} KB",
        sent * 100 / total,
        sent / 1024,
        total / 1024
    )
}

pub fn version_text(version: u16) -> String {
    if version < 100 {
        "unknown".to_owned()
    } else {
        let number = version - 100;
        format!("v{}.{} ({version})", number / 1000, number % 1000)
    }
}

pub fn size_text(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        let tenths = bytes * 10 / (1024 * 1024);
        format!("{}.{} MB", tenths / 10, tenths % 10)
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} bytes")
    }
}

pub fn tooltip(
    state: u8,
    question_summary: &str,
    received: u64,
    total: u64,
    sending: bool,
    peer: &str,
    firmware: &str,
) -> String {
    let mut tip = if !question_summary.is_empty() {
        format!("Files offered: {question_summary}")
    } else if !firmware.is_empty() {
        firmware.to_owned()
    } else if total > 0 {
        progress_row(received, total)
    } else if sending {
        "Sending".to_owned()
    } else {
        let message = state_message(state);
        if message.is_empty() {
            "Looking for the device".to_owned()
        } else {
            message.to_owned()
        }
    };
    if !peer.is_empty() {
        tip.push('\n');
        tip.push_str(peer);
    }
    format!("DeskHopPlus \u{2014} {tip}")
}

pub fn peer_row(state: u8, connected: Option<bool>) -> String {
    let Some(connected) = connected else {
        return String::new();
    };
    if !helper_allows_bulk(state) {
        return String::new();
    }
    if connected {
        "Other computer connected".to_owned()
    } else {
        "Other computer not connected".to_owned()
    }
}

pub fn note_line(note: u8, a: i32, b: i32, transport_reason: &str) -> String {
    match note {
        0 => "note with no code".to_owned(),
        1 => format!("ignoring a {} that arrived outside a session", type_name(a)),
        2 => format!(
            "ignoring a {} with the wrong correlation value",
            type_name(a)
        ),
        3 => format!("ignoring a {} that could not be decoded", type_name(a)),
        4 => format!("the hello could not be encoded (frame result {a})"),
        5 => "asking to be paired: the handshake is not completing".to_owned(),
        6 => format!(
            "released {a} of {b} channels: a partial acquisition is not a session"
        ),
        7 => "every channel refused \u{2014} the open failure above says whether another program holds it or the device has gone; retrying either way".to_owned(),
        8 => format!("protocol error on the channel (frame result {a})"),
        9 => format!("dropping a {} with no session key", type_name(a)),
        10 => format!("a device\u{2192}helper {} failed its tag", type_name(a)),
        11 => format!("dropping a {} with a counter already seen", type_name(a)),
        12 => format!("dropping a {} (auth result {b})", type_name(a)),
        13 => "received a hello_ack but have no board key".to_owned(),
        14 => "received a hello_ack with no stored nonce".to_owned(),
        15 => format!("a hello_ack of {a} bytes is too short to carry a board nonce"),
        16 => "could not derive a key against the board's \u{2014} this helper's stored key would not agree, or the pinned board key is not a point on the curve".to_owned(),
        17 => "device is a development build: channel authentication is compiled out".to_owned(),
        18 => format!(
            "device speaks protocol version {a}, this helper speaks {b}"
        ),
        19 => "the board granted pairing under a different identity key \u{2014} re-flashed, wiped past its identity sector, or swapped".to_owned(),
        20 => "paired by the device".to_owned(),
        21 => pair_refused(a),
        22 => "device heartbeat: first beat of the session".to_owned(),
        23 => format!("device heartbeat resumed after {}", seconds(a)),
        24 => format!("device heartbeat quiet for {}", seconds(a)),
        25 => format!(
            "the device ended the session: {}; this helper got {b} frame(s) out over that window",
            session_end(a)
        ),
        26 => format!(
            "listener detected: {a} refused frames in {b}ms"
        ),
27 => format!("no hello_ack within {}", seconds(a)),
        28 => format!("nothing from the device in {}", seconds(a)),
        29 => format!(
            "transport failed: {}",
            if transport_reason.is_empty() {
                "no reason given"
            } else {
                transport_reason
            }
        ),
        30 => format!(
            "the last {a} reconnections came inside {}",
            span(b)
        ),
        31 => format!(
            "the board's clipboard policy: {}, {}, size cap {b} MB",
            if a & i32::from(DH_CLIP_MAY_SEND) != 0 {
                "may send"
            } else {
                "may not send"
            },
            if a & i32::from(DH_CLIP_MAY_RECEIVE) != 0 {
                "may receive"
            } else {
                "may not receive"
            }
        ),
        32 => format!(
            "this helper has written {a} frame(s) since boot, {b} refused by the transport"
        ),
        33 => format!(
            "at the end the board had accepted {a} frame(s) from {b} report(s)"
        ),
        34 => format!("the board says it heard nothing for {a}ms"),
        35 => format!(
            "the board built {a} frame(s) for this helper; {b} never arrived"
        ),
        36 => format!(
            "a report from the board went missing; the reader resynced ({a} report(s) or partial frame(s) discarded this session)"
        ),
        37 => format!(
            "the board's inbound lost {a} report(s) and {b} peer frame(s)"
        ),
        38 => format!(
            "in the {b}ms before that the board's USB took {a} report(s)"
        ),
        39 => format!(
            "a device\u{2192}helper {} failed its tag; asking for it again rather than dropping the connection",
            type_name(a)
        ),
        _ => format!("note {note} ({a}, {b})"),
    }
}

fn helper_allows_bulk(state: u8) -> bool {
    matches!(
        state,
        HELPER_CONNECTED
            | HELPER_CONNECTED_CONFIG_MODE
            | HELPER_RECONNECTING_REPEATEDLY
            | HELPER_LISTENER_DETECTED
    )
}

fn seconds(ms: i32) -> String {
    format!("{:.1}s", f64::from(ms) / 1000.0)
}

fn span(ms: i32) -> String {
    if ms < 60_000 {
        seconds(ms)
    } else {
        format!("{:.1} min", f64::from(ms) / 60_000.0)
    }
}

fn line(result: &str) -> String {
    result.to_owned()
}

fn type_name(kind: i32) -> String {
    let kind = kind as u8;
    let name = match kind {
        HELLO => "hello",
        HELLO_ACK => "hello_ack",
        LISTENER_ALERT => "listener_alert",
        CLIP_POLICY => "clip_policy",
        HEARTBEAT => "heartbeat",
        DEVICE_HEARTBEAT => "device_heartbeat",
        SESSION_END => "session_end",
        PAIR_REQUEST => "pair_request",
        PAIR_GRANT => "pair_grant",
        PAIR_REFUSED => "pair_refused",
        HELLO_REFUSED => "hello_refused",
        DEVICE_DROPS => "device_drops",
        HOST_SLEEP => "host_sleep",
        DH_MSG_CFG_GET => "cfg_get",
        DH_MSG_CFG_VALUE => "cfg_value",
        DH_MSG_CFG_SET => "cfg_set",
        DH_MSG_CFG_SET_ACK => "cfg_set_ack",
        DH_MSG_CFG_SAVE => "cfg_save",
        DH_MSG_CFG_SAVE_ACK => "cfg_save_ack",
        DH_MSG_CFG_SERVICE => "cfg_service",
        DH_MSG_CFG_SERVICE_ACK => "cfg_service_ack",
        DH_MSG_CFG_TRACE => "cfg_trace",
        DH_MSG_CFG_TRACE_ACK => "cfg_trace_ack",
        DH_MSG_CFG_IMAGE => "cfg_image",
        DH_MSG_CFG_IMAGE_ACK => "cfg_image_ack",
        DH_MSG_PLACE => "place",
        DH_MSG_POS_QUERY => "pos_query",
        DH_MSG_POS_RESPONSE => "pos_response",
        DH_MSG_ARRIVAL => "arrival",
        PEER_HELPER => "peer_helper",
        DH_MSG_PLACE_REFUSED => "place_refused",
        DH_MSG_CLIP_OFFER => "clip_offer",
        DH_MSG_CLIP_REQUEST => "clip_request",
        DH_MSG_CLIP_CHUNK => "clip_chunk",
        DH_MSG_CLIP_DONE => "clip_done",
        DH_MSG_CLIP_CANCEL => "clip_cancel",
        DH_MSG_CLIP_RETRANSMIT => "clip_retransmit",
        DH_MSG_CLIP_CREDIT => "clip_credit",
        DH_MSG_SEAL_OFFER => "seal_offer",
        DH_MSG_SEAL_ACCEPT => "seal_accept",
        DH_MSG_SEAL_STALE => "seal_stale",
        DH_MSG_CLIP_RECEIVED => "clip_received",
        _ => return format!("frame of type 0x{kind:02x}"),
    };
    line(name)
}

fn pair_refused(reason: i32) -> String {
    match reason {
        0 => "pairing refused: no window open".to_owned(),
        1 => "pairing refused: board already has a registration".to_owned(),
        other => format!("pairing refused: reason {other}"),
    }
}

fn session_end(reason: i32) -> String {
    match reason {
        0 => "unspecified".to_owned(),
        1 => "liveness timeout".to_owned(),
        2 => "protocol error".to_owned(),
        3 => "this helper is not paired".to_owned(),
        4 => "the board lost a report, so the stream had a gap in it".to_owned(),
        other => format!("reason {other}"),
    }
}

const _: () = assert!(DH_HELPER_STATE_COUNT == 10);
