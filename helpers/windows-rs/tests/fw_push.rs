// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::core::{DH_CFG_IMAGE_DATA_HEAD_SIZE, DH_FRAME_MAX_PAYLOAD};
use deskhop_helper::fw_image::{
    FW_IMAGE_BASE, FW_IMAGE_PAGE, FW_IMAGE_PAGES, FW_IMAGE_SIZE, FW_UF2_FAMILY_RP2040,
};
use deskhop_helper::fw_push::{FrameKind, FwPush, FwVerdict, Phase, fw_verdict};

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn whole_uf2() -> Vec<u8> {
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
        for byte in 0..FW_IMAGE_PAGE as usize {
            file[at + 32 + byte] = page as u8;
        }
        put_u32(&mut file, at + 508, 0x0AB1_6F30);
    }
    file
}

#[test]
fn the_whole_image_goes_out_once_in_payload_sized_frames() {
    let mut push = FwPush::default();
    push.load(&whole_uf2()).expect("whole UF2 was refused");
    assert_eq!(push.total(), FW_IMAGE_SIZE);
    push.begin();

    let mut begins = 0;
    let mut finishes = 0;
    let mut frames = 0;
    let mut bytes = 0;
    let mut tail = 0;
    loop {
        let frame = push.next_frame();
        match frame.kind {
            FrameKind::None => break,
            FrameKind::Begin => {
                begins += 1;
                assert!(push.answered(frame.length, 0, 0));
            }
            FrameKind::Data => {
                frames += 1;
                bytes += frame.length;
                tail = frame.length;
                assert!(push.answered(frame.length, frame.offset + frame.length, 0));
            }
            FrameKind::Finish => {
                finishes += 1;
                assert!(push.answered(0, FW_IMAGE_SIZE, 0));
            }
        }
    }

    assert_eq!(begins, 1);
    assert_eq!(frames, 69);
    assert_eq!(finishes, 1);
    assert_eq!(bytes, FW_IMAGE_SIZE);
    assert_eq!(tail, 4 * FW_IMAGE_PAGE);
    assert_eq!(push.phase(), Phase::Rebooting);
    assert_eq!(push.next_frame().kind, FrameKind::None);
}

#[test]
fn every_data_frame_fits_and_starts_at_the_board_reported_offset() {
    assert_eq!(FwPush::FRAME_BYTES, 15 * FW_IMAGE_PAGE);
    assert!(DH_CFG_IMAGE_DATA_HEAD_SIZE + FwPush::FRAME_BYTES as usize <= DH_FRAME_MAX_PAYLOAD);

    let mut push = FwPush::default();
    push.load(&whole_uf2()).unwrap();
    push.begin();
    let begin = push.next_frame();
    assert_eq!(begin.kind, FrameKind::Begin);
    assert_eq!(begin.length, FW_IMAGE_SIZE);
    assert!(push.answered(begin.length, 0, 0));

    let mut expected = 0;
    for _ in 0..3 {
        let frame = push.next_frame();
        assert_eq!(frame.kind, FrameKind::Data);
        assert_eq!(frame.offset, expected);
        assert_eq!(frame.length, FwPush::FRAME_BYTES);
        expected += frame.length;
        assert!(push.answered(frame.length, expected, 0));
    }
    assert_eq!(push.sent(), 3 * FwPush::FRAME_BYTES);
}

#[test]
fn wrong_offsets_refusals_and_bad_finishes_stop_the_push() {
    let mut push = FwPush::default();
    push.load(&whole_uf2()).unwrap();
    push.begin();
    let begin = push.next_frame();
    assert!(push.answered(begin.length, 0, 0));
    let page = push.next_frame();
    assert!(!push.answered(page.length, page.length + FW_IMAGE_PAGE, 0));
    assert_eq!(push.phase(), Phase::Failed);
    assert!(push.failure().contains("expected"));
    assert_eq!(push.next_frame().kind, FrameKind::None);

    let mut refused = FwPush::default();
    refused.load(&whole_uf2()).unwrap();
    refused.begin();
    let begin = refused.next_frame();
    assert!(refused.answered(begin.length, 0, 0));
    let page = refused.next_frame();
    assert!(!refused.answered(page.length, 0, 8));
    assert!(refused.failure().contains("refused a page"));
    assert!(refused.failure().contains('8'));

    let mut short_finish = FwPush::default();
    short_finish.load(&whole_uf2()).unwrap();
    short_finish.begin();
    let begin = short_finish.next_frame();
    assert!(short_finish.answered(begin.length, 0, 0));
    loop {
        let frame = short_finish.next_frame();
        if frame.kind == FrameKind::Finish {
            break;
        }
        assert!(short_finish.answered(frame.length, frame.offset + frame.length, 0));
    }
    assert!(!short_finish.answered(0, 3 * FW_IMAGE_PAGE, 0));
    assert_eq!(short_finish.phase(), Phase::Failed);
    assert!(short_finish.failure().contains("after the finish"));
}

#[test]
fn progress_version_verdicts_and_retry_follow_the_push_state() {
    let mut file = whole_uf2();
    let metadata_page = (FW_IMAGE_SIZE - 4096) / FW_IMAGE_PAGE;
    let payload = metadata_page as usize * 512 + 32;
    file[payload..payload + FW_IMAGE_PAGE as usize].fill(0);
    file[payload] = 0x0d;
    file[payload + 1] = 0xf0;
    file[payload + 4] = 0x52;
    file[payload + 5] = 0x04;

    let mut push = FwPush::default();
    push.load(&file).unwrap();
    assert!(push.has_version());
    assert_eq!(push.version(), 1106);
    assert_eq!(push.percent(), 0);
    push.begin();
    let begin = push.next_frame();
    assert!(push.answered(begin.length, 0, 0));
    let page = push.next_frame();
    assert!(push.answered(page.length, page.offset + page.length, 0));
    assert_eq!(push.percent(), page.length * 100 / FW_IMAGE_SIZE);

    assert_eq!(fw_verdict(true, 1107, true, 1107), FwVerdict::Updated);
    assert_eq!(fw_verdict(true, 1106, true, 1107), FwVerdict::DidNotTake);
    assert_eq!(fw_verdict(true, 1107, false, 0), FwVerdict::UpdatedUnnamed);
    assert_eq!(fw_verdict(false, 1107, true, 1107), FwVerdict::NotAnswered);

    push.fail("test failure");
    push.begin();
    assert_eq!(push.phase(), Phase::Beginning);
    assert_eq!(push.sent(), 0);
}
