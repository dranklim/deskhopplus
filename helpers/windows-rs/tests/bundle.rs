// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::bundle::{BundlePart, PART_PNG, PART_TEXT, PARTS_MAX, pack, unpack};

#[test]
fn text_and_png_pack_to_the_documented_layout_and_round_trip() {
    let png = [0x89, b'P', b'N', b'G'];
    let parts = [
        BundlePart {
            kind: PART_TEXT,
            bytes: b"hi",
        },
        BundlePart {
            kind: PART_PNG,
            bytes: &png,
        },
    ];

    let packed = pack(&parts).expect("text and PNG must pack");

    assert_eq!(
        packed,
        [
            0, 2, 0, 0, 0, b'h', b'i', 1, 4, 0, 0, 0, 0x89, b'P', b'N', b'G'
        ]
    );
    let unpacked = unpack(&packed).expect("packed bundle must unpack");
    assert_eq!(unpacked.len(), 2);
    assert_eq!(unpacked[0].kind, PART_TEXT);
    assert_eq!(unpacked[0].bytes, b"hi");
    assert_eq!(unpacked[1].kind, PART_PNG);
    assert_eq!(unpacked[1].bytes, png);
}

#[test]
fn a_part_that_runs_past_the_payload_is_refused() {
    assert!(unpack(&[0, 9, 0, 0, 0, b'h', b'i']).is_none());
    assert!(unpack(&[0, 2, 0]).is_none());
    assert!(unpack(&[0, 2, 0, 0, 0, b'h', b'i', 1, 1, 0, 0, 0]).is_none());
}

#[test]
fn an_unknown_part_is_skipped_when_a_known_part_survives() {
    let payload = [7, 3, 0, 0, 0, b'r', b't', b'f', 0, 2, 0, 0, 0, b'h', b'i'];

    let parts = unpack(&payload).expect("known text must survive an unknown part");

    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].kind, PART_TEXT);
    assert_eq!(parts[0].bytes, b"hi");
    assert!(unpack(&[]).is_none());
    assert!(unpack(&[7, 1, 0, 0, 0, b'x']).is_none());
    assert!(pack(&[]).is_none());
}

#[test]
fn an_empty_part_round_trips_but_too_many_parts_are_refused() {
    let empty = [BundlePart {
        kind: PART_TEXT,
        bytes: &[],
    }];
    assert_eq!(pack(&empty), Some(vec![0, 0, 0, 0, 0]));
    let unpacked = unpack(&[0, 0, 0, 0, 0]).expect("an empty text part is legal");
    assert_eq!(unpacked.len(), 1);
    assert_eq!(unpacked[0].kind, PART_TEXT);
    assert!(unpacked[0].bytes.is_empty());

    let too_many = vec![
        BundlePart {
            kind: PART_TEXT,
            bytes: b"x",
        };
        PARTS_MAX + 1
    ];
    assert!(pack(&too_many).is_none());
}
