/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include "fw_push.h"

#include <algorithm>

namespace deskhop {

bool FwPush::load(const std::vector<uint8_t> &uf2, std::string *why) {
    std::vector<uint8_t> image;
    if (!fw_image_load(uf2, &image, why)) return false;
    image_ = std::move(image);
    const FwImageVersion stated = fw_image_version(image_);
    has_version_ = stated.found;
    version_ = stated.version;
    phase_ = Phase::Idle;
    sent_ = 0;
    finish_offered_ = false;
    failure_.clear();
    return true;
}

void FwPush::begin() {
    if (image_.empty()) {
        fail("no image to push");
        return;
    }
    phase_ = Phase::Beginning;
    sent_ = 0;
    finish_offered_ = false;
    failure_.clear();
}

FwPush::Frame FwPush::next() {
    Frame frame;
    if (image_.empty()) return frame;
    const uint32_t total = static_cast<uint32_t>(image_.size());
    switch (phase_) {
    case Phase::Beginning:
        /* The begin names the whole image; nothing follows it until the board
           says it has taken the size. */
        frame.kind = Frame::Kind::Begin;
        frame.offset = 0;
        frame.length = total;
        return frame;
    case Phase::Sending:
        if (sent_ < total) {
            frame.kind = Frame::Kind::Data;
            frame.offset = sent_;
            /* The last frame is what is left: 256 KB is 68 frames of 3840 and a
               last one of 1024, which is four whole pages. */
            frame.length = std::min(kFrameBytes, total - sent_);
            return frame;
        }
        /* Every page is in: the finish is next, and it is offered once. */
        phase_ = Phase::Finishing;
        finish_offered_ = false;
        [[fallthrough]];
    case Phase::Finishing:
        if (finish_offered_) return frame; /* waiting on the board's answer */
        finish_offered_ = true;
        frame.kind = Frame::Kind::Finish;
        return frame;
    default:
        /* Idle, Rebooting, Failed: nothing more to send. */
        return frame;
    }
}

bool FwPush::answered(uint32_t length, uint32_t offset, uint8_t status) {
    if (phase_ == Phase::Idle || phase_ == Phase::Rebooting) return phase_ == Phase::Rebooting;
    if (status != DH_CFG_OK) {
        /* A refusal names its reason and stops the push: a page the board will
           not take is not one to keep sending after. */
        fail("the board refused " +
             std::string(phase_ == Phase::Beginning  ? "the begin"
                         : phase_ == Phase::Sending  ? "a page"
                                                     : "the finish") +
             " (status " + std::to_string(static_cast<int>(status)) + ")");
        return false;
    }
    const uint32_t total = static_cast<uint32_t>(image_.size());
    if (phase_ == Phase::Beginning) {
        if (offset != 0) {
            fail("the board says it stands at " + std::to_string(offset) +
                 " right after taking the size of the image");
            return false;
        }
        phase_ = Phase::Sending;
        return true;
    }
    if (phase_ == Phase::Sending) {
        /* The board's own account of where it is, and it has to be the page
           after the ones just sent: anything else is a frame that did not land
           where this thinks it did, and carrying on from a number nobody can
           vouch for writes the wrong page over a good one. */
        const uint32_t want = sent_ + length;
        if (offset != want) {
            fail("the board is at " + std::to_string(offset) + " after the frame for " +
                 std::to_string(sent_) + " of " + std::to_string(length) + " bytes; expected " +
                 std::to_string(want));
            return false;
        }
        sent_ = offset;
        if (sent_ >= total) phase_ = Phase::Finishing;
        return true;
    }
    /* Finishing: the CRC agreed, so the board is restarting into the image. */
    if (offset != total) {
        fail("the board is at " + std::to_string(offset) + " of " + std::to_string(total) +
             " after the finish said the image was written");
        return false;
    }
    phase_ = Phase::Rebooting;
    return true;
}

FwVerdict fw_verdict(bool board_answered, uint16_t reported, bool expected_known,
                     uint16_t expected) {
    if (!board_answered) return FwVerdict::NotAnswered;
    if (!expected_known) return FwVerdict::UpdatedUnnamed;
    return reported == expected ? FwVerdict::Updated : FwVerdict::DidNotTake;
}

void FwPush::fail(const std::string &why) {
    phase_ = Phase::Failed;
    failure_ = why;
    sent_ = 0;
}

}  // namespace deskhop
