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

#[test]
fn an_empty_or_malformed_push_reports_failure_without_emitting_frames() {
    let mut empty = FwPush::default();
    assert!(!empty.answered(0, 0, 0));
    empty.begin();
    assert_eq!(empty.phase(), Phase::Failed);
    assert_eq!(empty.failure(), "no image to push");
    assert_eq!(
        empty.next_frame(),
        deskhop_helper::fw_push::Frame::default()
    );

    empty.fail("reset");
    assert_eq!(
        empty.load(&[0; 512]).unwrap_err(),
        "block 0 is not a UF2 block"
    );
    assert_eq!(empty.phase(), Phase::Failed);
}

#[test]
fn begin_and_finish_refusals_and_wrong_offsets_stop_at_the_reported_stage() {
    let mut begin_offset = FwPush::default();
    begin_offset.load(&whole_uf2()).unwrap();
    begin_offset.begin();
    let begin = begin_offset.next_frame();
    assert!(!begin_offset.answered(begin.length, FW_IMAGE_PAGE, 0));
    assert_eq!(begin_offset.phase(), Phase::Failed);
    assert!(
        begin_offset
            .failure()
            .contains("right after taking the size")
    );

    let mut begin_refusal = FwPush::default();
    begin_refusal.load(&whole_uf2()).unwrap();
    begin_refusal.begin();
    let begin = begin_refusal.next_frame();
    assert!(!begin_refusal.answered(begin.length, 0, 7));
    assert!(begin_refusal.failure().contains("refused the begin"));

    let mut finish_refusal = FwPush::default();
    finish_refusal.load(&whole_uf2()).unwrap();
    finish_refusal.begin();
    let begin = finish_refusal.next_frame();
    assert!(finish_refusal.answered(begin.length, 0, 0));
    loop {
        let frame = finish_refusal.next_frame();
        if frame.kind == FrameKind::Finish {
            break;
        }
        assert!(finish_refusal.answered(frame.length, frame.offset + frame.length, 0));
    }
    assert!(!finish_refusal.answered(0, FW_IMAGE_SIZE, 9));
    assert!(finish_refusal.failure().contains("refused the finish"));
}

#[test]
fn a_finish_is_offered_once_and_reboot_answers_have_no_more_work() {
    let mut push = FwPush::default();
    push.load(&whole_uf2()).unwrap();
    push.begin();
    let begin = push.next_frame();
    assert!(push.answered(begin.length, 0, 0));
    loop {
        let frame = push.next_frame();
        if frame.kind == FrameKind::Finish {
            assert_eq!(frame.length, 0);
            assert_eq!(frame.offset, 0);
            assert_eq!(push.next_frame().kind, FrameKind::None);
            assert!(push.answered(0, FW_IMAGE_SIZE, 0));
            break;
        }
        assert!(push.answered(frame.length, frame.offset + frame.length, 0));
    }

    assert_eq!(push.phase(), Phase::Rebooting);
    assert_eq!(push.percent(), 100);
    assert!(push.answered(0, 0, 0));
    assert_eq!(push.next_frame().kind, FrameKind::None);
}
