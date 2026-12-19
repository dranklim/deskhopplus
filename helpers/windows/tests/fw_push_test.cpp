/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The firmware push's own decisions (helpers/windows/src/fw_push.cpp).
 *
 * The board answers every image frame with the offset it has reached, and this
 * is what turns that answer into the next frame. No Win32 and no session in the
 * way: what is checked here is the arithmetic and the phase changes, which is
 * where a push goes wrong — a frame that is too big to leave the helper, a push
 * that carries on from an offset the board never gave, a finish that reports an
 * image nobody wrote.
 */

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include "dh_config_frame.h"
#include "dh_frame.h"
#include "fw_image.h"
#include "fw_push.h"

using deskhop::FwPush;
using deskhop::FwVerdict;
using deskhop::fw_verdict;

static int failures = 0;

#define CHECK(cond, what)                                               \
    do {                                                                \
        if (!(cond)) {                                                  \
            ++failures;                                                 \
            printf("FAIL %s:%d %s\n", __FILE__, __LINE__, (what));      \
        }                                                               \
    } while (0)

namespace {

/* A whole .uf2 for this board: page `n`'s bytes are all `n` so a page written
   at the wrong offset is visible in the image. */
std::vector<uint8_t> whole_uf2() {
    const uint32_t pages = deskhop::kFwImagePages;
    std::vector<uint8_t> file((size_t)pages * 512, 0);
    auto put = [&file](size_t at, uint32_t v) {
        file[at] = (uint8_t)(v & 0xff);
        file[at + 1] = (uint8_t)((v >> 8) & 0xff);
        file[at + 2] = (uint8_t)((v >> 16) & 0xff);
        file[at + 3] = (uint8_t)((v >> 24) & 0xff);
    };
    for (uint32_t page = 0; page < pages; ++page) {
        const size_t at = (size_t)page * 512;
        put(at + 0, 0x0A324655u);
        put(at + 4, 0x9E5D5157u);
        put(at + 8, 0x00002000u);
        put(at + 12, deskhop::kFwImageBase + page * deskhop::kFwImagePage);
        put(at + 16, deskhop::kFwImagePage);
        put(at + 20, page);
        put(at + 24, pages);
        put(at + 28, 0xE48BFF56u);
        for (uint32_t i = 0; i < deskhop::kFwImagePage; ++i) file[at + 32 + i] = (uint8_t)page;
        put(at + 508, 0x0AB16F30u);
    }
    return file;
}

/* A board that takes every frame and answers with the offset a real one would:
   the begin stands at 0, a page frame moves it on by its length, the finish
   reports the whole image. */
struct Board {
    uint32_t at = 0;
    uint32_t frames = 0;   /* data frames taken */
    uint32_t bytes = 0;    /* image bytes taken */
    uint32_t tail = 0;     /* length of the last frame */
    uint32_t begins = 0;
    uint32_t finishes = 0;

    uint8_t take(const FwPush::Frame &frame) {
        if (frame.kind == FwPush::Frame::Kind::Begin) {
            begins++;
            at = 0;
            return DH_CFG_OK;
        }
        if (frame.kind == FwPush::Frame::Kind::Data) {
            frames++;
            bytes += frame.length;
            tail = frame.length;
            at = frame.offset + frame.length;
            return DH_CFG_OK;
        }
        if (frame.kind == FwPush::Frame::Kind::Finish) {
            finishes++;
            at = (uint32_t)deskhop::kFwImageSize;
            return DH_CFG_OK;
        }
        return DH_CFG_ERR_REFUSED;
    }
};

/* Runs a whole push to its end, and says how many frames it took. */
uint32_t run(FwPush &push, Board &board) {
    uint32_t sent = 0;
    for (;;) {
        const FwPush::Frame frame = push.next();
        if (frame.kind == FwPush::Frame::Kind::None) return sent;
        const uint8_t status = board.take(frame);
        if (!push.answered(frame.length, board.at, status)) return sent;
        sent++;
        if (push.phase() == FwPush::Phase::Rebooting) return sent;
    }
}

void test_a_frame_fits_one_payload() {
    /* Sixteen pages is 4103 bytes with the head, and the session's payload is
       4096: that frame never leaves the helper. The arithmetic here is what
       makes it impossible rather than a number someone has to remember. */
    CHECK(FwPush::kFrameBytes == 15u * DH_CFG_IMAGE_PAGE, "a frame is not fifteen pages");
    CHECK(DH_CFG_IMAGE_DATA_HEAD_SIZE + FwPush::kFrameBytes <= DH_FRAME_MAX_PAYLOAD,
          "a page frame would not fit one payload");
    CHECK(FwPush::kFrameBytes % DH_CFG_IMAGE_PAGE == 0, "a frame is not whole pages");
}

void test_the_whole_image_goes_out_a_frame_at_a_time() {
    FwPush push;
    std::string why;
    CHECK(push.load(whole_uf2(), &why), "a whole .uf2 would not load");
    CHECK(push.total() == deskhop::kFwImageSize, "the image is not the size the board holds");

    push.begin();
    Board board;
    const uint32_t frames = run(push, board);

    /* One begin, then the pages, then the finish: 262144 is 68 frames of 3840
       and a last one of 1024 — four whole pages, not a frame with a ragged end. */
    CHECK(board.begins == 1, "the push did not begin exactly once");
    CHECK(board.frames == 69, "the image did not go out in sixty-nine page frames");
    CHECK(board.finishes == 1, "the push did not finish exactly once");
    CHECK(frames == 71, "the push took a frame it should not have");
    CHECK(board.bytes == deskhop::kFwImageSize, "the frames did not carry the whole image");
    CHECK(board.tail == 4u * DH_CFG_IMAGE_PAGE, "the last frame is not the four pages left");
    CHECK(push.phase() == FwPush::Phase::Rebooting, "the push did not come to its reboot");
    CHECK(push.next().kind == FwPush::Frame::Kind::None, "a frame was offered after the reboot");
}

void test_each_frame_starts_where_the_board_said() {
    FwPush push;
    std::string why;
    CHECK(push.load(whole_uf2(), &why), "a whole .uf2 would not load");
    push.begin();
    Board board;

    /* The begin, then three page frames by hand: each one's offset is the one
       the board's last answer gave, not something counted here. */
    const FwPush::Frame begin = push.next();
    CHECK(begin.kind == FwPush::Frame::Kind::Begin && begin.length == deskhop::kFwImageSize,
          "the begin does not name the whole image");
    CHECK(push.answered(begin.length, 0, DH_CFG_OK), "the begin's answer stopped the push");

    uint32_t expect = 0;
    for (int i = 0; i < 3; ++i) {
        const FwPush::Frame frame = push.next();
        CHECK(frame.kind == FwPush::Frame::Kind::Data, "a page frame was expected");
        CHECK(frame.offset == expect, "a page frame does not start where the board stands");
        CHECK(frame.length == FwPush::kFrameBytes, "a page frame is not a full frame");
        expect += frame.length;
        board.at = frame.offset + frame.length;
        CHECK(push.answered(frame.length, board.at, DH_CFG_OK), "a page's answer stopped the push");
    }
    CHECK(push.sent() == 3u * FwPush::kFrameBytes, "the push lost track of where the board is");
}

void test_an_offset_the_frame_cannot_account_for_stops_the_push() {
    FwPush push;
    std::string why;
    CHECK(push.load(whole_uf2(), &why), "a whole .uf2 would not load");
    push.begin();
    const FwPush::Frame begin = push.next();
    CHECK(push.answered(begin.length, 0, DH_CFG_OK), "the begin's answer stopped the push");

    const FwPush::Frame frame = push.next();
    /* The board says it is somewhere the frame just sent does not explain — a
       page that did not land where this thinks. Carrying on would write the next
       frame over a page nobody can vouch for. */
    CHECK(!push.answered(frame.length, frame.length + DH_CFG_IMAGE_PAGE, DH_CFG_OK),
          "an offset the frame cannot account for was accepted");
    CHECK(push.phase() == FwPush::Phase::Failed, "the push did not stop");
    CHECK(push.failure().find("expected") != std::string::npos,
          "the refusal does not say what was expected");
    CHECK(push.next().kind == FwPush::Frame::Kind::None, "a frame was offered after a failure");
}

void test_a_refusal_stops_the_push_and_names_its_reason() {
    FwPush push;
    std::string why;
    CHECK(push.load(whole_uf2(), &why), "a whole .uf2 would not load");
    push.begin();
    const FwPush::Frame begin = push.next();
    CHECK(begin.kind == FwPush::Frame::Kind::Begin, "the begin was expected");
    CHECK(push.answered(begin.length, 0, DH_CFG_OK), "the begin's answer stopped the push");
    const FwPush::Frame page = push.next();
    CHECK(page.kind == FwPush::Frame::Kind::Data, "the page frame was expected");
    CHECK(!push.answered(page.length, 0, DH_CFG_ERR_BUSY),
          "the board's refusal of a page was taken for an answer");
    CHECK(push.phase() == FwPush::Phase::Failed, "a refusal did not stop the push");
    CHECK(push.failure().find("refused a page") != std::string::npos,
          "the refusal does not say which frame was refused");
    CHECK(push.failure().find(std::to_string((int)DH_CFG_ERR_BUSY)) != std::string::npos,
          "the refusal does not carry the board's status");
}

void test_a_finish_that_reports_a_short_image_stops_the_push() {
    FwPush push;
    std::string why;
    CHECK(push.load(whole_uf2(), &why), "a whole .uf2 would not load");
    push.begin();
    const FwPush::Frame begin = push.next();
    CHECK(push.answered(begin.length, 0, DH_CFG_OK), "the begin's answer stopped the push");

    /* Every page, then a finish that claims success while the board stands at
       page 3: a board that says it wrote the image when it did not is not one to
       restart into it. */
    uint32_t at = 0;
    for (;;) {
        const FwPush::Frame frame = push.next();
        if (frame.kind == FwPush::Frame::Kind::Finish) break;
        at = frame.offset + frame.length;
        if (!push.answered(frame.length, at, DH_CFG_OK)) {
            CHECK(false, "a page frame of a good image stopped the push");
            return;
        }
    }
    CHECK(!push.answered(0, 3u * DH_CFG_IMAGE_PAGE, DH_CFG_OK),
          "a finish that reports a short image was accepted");
    CHECK(push.phase() == FwPush::Phase::Failed, "the push did not stop on the short finish");
    CHECK(push.failure().find("after the finish") != std::string::npos,
          "the refusal does not say it came after the finish");
}

void test_a_file_that_is_not_an_image_never_starts() {
    FwPush push;
    std::string why;
    CHECK(!push.load(std::vector<uint8_t>(600, 0), &why), "a file that is not a .uf2 was loaded");
    CHECK(!why.empty(), "the refusal to load came with no reason");
    CHECK(push.phase() == FwPush::Phase::Idle, "a file that did not load left the push running");
    CHECK(push.next().kind == FwPush::Frame::Kind::None, "a frame was offered with no image");
}

/* What the tray shows while a push runs, and what it quotes about the image:
   both come out of here, so both are checked here. */
void test_the_push_says_how_far_in_it_is_and_what_version_it_carries() {
    FwPush push;
    std::string why;
    std::vector<uint8_t> file = whole_uf2();
    /* The metadata page, stamped the way the build stamps it: every page's bytes
       are its own number in whole_uf2(), so the last page has to be rewritten
       rather than patched. */
    const uint32_t page = deskhop::kFwImageMetadataOffset / deskhop::kFwImagePage;
    uint8_t *payload = file.data() + (size_t)page * 512 + 32;
    std::memset(payload, 0, deskhop::kFwImagePage);
    payload[0] = 0x0d;
    payload[1] = 0xf0; /* magic 0xf00d */
    payload[4] = 0x52;
    payload[5] = 0x04; /* version 1106, the same number the board reports */

    CHECK(push.load(file, &why), "a whole .uf2 would not load");
    CHECK(push.has_version() && push.version() == 1106,
          "the version in the image was not picked up ready to be quoted back");
    CHECK(push.percent() == 0, "a push that has not begun reads as nothing sent");

    push.begin();
    const FwPush::Frame begin = push.next();
    CHECK(push.answered(begin.length, 0, DH_CFG_OK), "the begin's answer stopped the push");
    CHECK(push.percent() == 0, "the begin moved the percent without a page landing");

    const FwPush::Frame page_frame = push.next();
    CHECK(push.answered(page_frame.length, page_frame.offset + page_frame.length, DH_CFG_OK),
          "the first page was refused");
    CHECK(push.percent() == page_frame.length * 100u / deskhop::kFwImageSize,
          "the percent did not follow the pages that landed");

    Board board;
    run(push, board);
    CHECK(push.phase() == FwPush::Phase::Rebooting, "the push did not reach the reboot");
    CHECK(push.percent() == 100, "a push that is rebooting does not read 100%");
    CHECK(push.version() == 1106, "the version changed while the push ran");

    /* A file with no metadata page is still pushable: it just has no version to
       quote, which is the caller's cue to say so rather than guess one. */
    FwPush bare;
    CHECK(bare.load(whole_uf2(), &why), "a .uf2 with no metadata page would not load");
    CHECK(!bare.has_version() && bare.version() == 0,
          "an image with no metadata page claimed a version");
}

/* The verdict, which is where the push was reported as success while the board
   was still on the old image. Branches, not arithmetic — and therefore exactly
   the kind of thing that has to be written down as a test. */
void test_the_verdict_says_whether_the_board_is_running_the_image() {
    CHECK(fw_verdict(true, 1107, true, 1107) == FwVerdict::Updated,
          "the board reporting the version that was sent is not a success");
    CHECK(fw_verdict(true, 1106, true, 1107) == FwVerdict::DidNotTake,
          "a board on an older version than the image was called a success");
    CHECK(fw_verdict(true, 1108, true, 1107) == FwVerdict::DidNotTake,
          "a board on a newer version than the image was called a success");
    CHECK(fw_verdict(true, 1107, false, 0) == FwVerdict::UpdatedUnnamed,
          "an image that named no version cannot be a success or a failure");
    CHECK(fw_verdict(false, 1107, true, 1107) == FwVerdict::NotAnswered,
          "a board that said nothing was counted as answering");
    /* The case the hardware hit: 1.6 sent, 1.7 reported back. */
    CHECK(fw_verdict(true, 1107, true, 1106) == FwVerdict::DidNotTake,
          "a board that came back on the version it was replacing was called updated");
}

void test_a_failed_push_can_be_started_again() {
    FwPush push;
    std::string why;
    CHECK(push.load(whole_uf2(), &why), "a whole .uf2 would not load");
    push.begin();
    const FwPush::Frame begin = push.next();
    CHECK(push.answered(begin.length, 0, DH_CFG_OK), "the begin's answer stopped the push");
    const FwPush::Frame page = push.next();
    CHECK(!push.answered(page.length, 0, DH_CFG_ERR_OUT_OF_ORDER), "a stale offset was accepted");
    CHECK(push.phase() == FwPush::Phase::Failed, "the push did not stop");

    /* The retry is the repair: the image is still loaded, and the push starts
       again at page 0 rather than wherever it stopped. */
    push.begin();
    CHECK(push.phase() == FwPush::Phase::Beginning, "the retry did not begin");
    CHECK(push.sent() == 0, "the retry did not go back to the first page");
    Board board;
    run(push, board);
    CHECK(push.phase() == FwPush::Phase::Rebooting, "the retry did not reach the reboot");
    CHECK(board.bytes == deskhop::kFwImageSize, "the retry did not send the whole image");
}

}  // namespace

int main() {
    test_a_frame_fits_one_payload();
    test_the_whole_image_goes_out_a_frame_at_a_time();
    test_each_frame_starts_where_the_board_said();
    test_an_offset_the_frame_cannot_account_for_stops_the_push();
    test_a_refusal_stops_the_push_and_names_its_reason();
    test_a_finish_that_reports_a_short_image_stops_the_push();
    test_a_file_that_is_not_an_image_never_starts();
    test_the_push_says_how_far_in_it_is_and_what_version_it_carries();
    test_the_verdict_says_whether_the_board_is_running_the_image();
    test_a_failed_push_can_be_started_again();

    if (failures == 0)
        printf("fw_push_test: a frame fits one payload, the whole image goes out a frame at a "
               "time from the offset the board gave, and a refusal or an offset the frame cannot "
               "account for stops the push with the reason written down\n");
    return failures == 0 ? 0 : 1;
}
