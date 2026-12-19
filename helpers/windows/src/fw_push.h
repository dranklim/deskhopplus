/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
/*
 * The firmware push's decisions, with no Win32 and no session in them.
 *
 * The board answers every image frame with the offset it has reached, so what
 * goes out next is decided from that answer and nothing else: what this owns is
 * the arithmetic and the phase changes around it. main.cpp owns the dialog, the
 * send and the session, which is why this can be tested on any machine — and
 * why a frame that would not fit one payload (sixteen pages is 4103 bytes. one
 * payload is 4096) is impossible here rather than a bug waiting for a user.
 */

#include <cstdint>
#include <string>
#include <vector>

#include "dh_config_frame.h"
#include "dh_frame.h"
#include "fw_image.h"

namespace deskhop {

class FwPush {
  public:
    /* How much of the image goes in one frame: as many whole pages as fit one
       payload, which is the session's own limit and the board's own page size.
       Derived, never written down twice — a frame of sixteen pages is 4103
       bytes and would never leave the helper, so the arithmetic makes that
       impossible rather than leaving it to whoever edits the number next. */
    static constexpr uint32_t kFrameBytes =
        (((DH_FRAME_MAX_PAYLOAD - DH_CFG_IMAGE_DATA_HEAD_SIZE) / DH_CFG_IMAGE_PAGE) *
         DH_CFG_IMAGE_PAGE);

    static_assert(DH_CFG_IMAGE_DATA_HEAD_SIZE < DH_FRAME_MAX_PAYLOAD,
                  "an image data head that does not fit one payload");
    static_assert(kFrameBytes >= DH_CFG_IMAGE_PAGE, "not one whole page in a frame");

    /* What the caller is to send. `Begin` and `Finish` carry no bytes; `Data`
       is `length` bytes of the image at `offset`. `None` is nothing to do. */
    struct Frame {
        enum class Kind { None, Begin, Data, Finish };
        Kind kind = Kind::None;
        uint32_t offset = 0;
        uint32_t length = 0;
    };

    enum class Phase { Idle, Beginning, Sending, Finishing, Rebooting, Failed };

    /* The user picked a .uf2: parsed into the image, ready to push. False and a
       sentence when the file cannot be pushed at all. */
    bool load(const std::vector<uint8_t> &uf2, std::string *why);

    /* Start again from the first page, for a file already loaded. */
    void begin();

    /* The next frame worth sending, given where the board says its image stands. */
    Frame next();

    /* The board's answer to a frame of `length` bytes: `offset` is where the
       board says its image stands now, `status` its verdict. False when the push
       has stopped — `failure()` says why. */
    bool answered(uint32_t length, uint32_t offset, uint8_t status);

    void fail(const std::string &why);

    Phase phase() const { return phase_; }
    uint32_t sent() const { return sent_; }
    uint32_t total() const { return static_cast<uint32_t>(image_.size()); }
    /* How far in: whole percent of the image, truncated, and 100 only once
       every page is in — what the tray puts in front of the user while the
       push runs, so "is it doing anything" has an answer other than the log. */
    uint32_t percent() const {
        if (phase_ == Phase::Rebooting) return 100;
        const uint32_t total = this->total();
        return total == 0 ? 0 : sent_ * 100u / total;
    }
    /* The version the image says it is — out of the metadata page the
       post-build step stamps, which travels with the image (fw_image.h). False
       when the image carries no such record, which is not a reason to refuse
       it, only a reason not to quote a version for it. */
    bool has_version() const { return has_version_; }
    uint16_t version() const { return version_; }
    const std::string &failure() const { return failure_; }
    const std::vector<uint8_t> &image() const { return image_; }

  private:
    std::vector<uint8_t> image_;
    bool has_version_ = false;
    uint16_t version_ = 0;
    Phase phase_ = Phase::Idle;
    /* Where the board says its image stands: taken from its answers, never
       counted here, so a frame that went missing cannot move the push on. */
    uint32_t sent_ = 0;
    /* The finish is offered once and then waited on: the page before it may
       still be in flight when the last page's answer lands. */
    bool finish_offered_ = false;
    std::string failure_;
};

/*
 * What the board's answer to "which version are you running" means.
 *
 * A push is only proved by this: the finish says the image the board holds has
 * the right checksum, and this says the board is *running* it. Kept out of
 * main.cpp so the branches are testable — the one that went wrong on hardware
 * was a branch order, not arithmetic: the question was put while the old image
 * was still up, and the answer ("v1.7", when 1.6 had just been sent) was
 * reported as success.
 */
enum class FwVerdict {
    /* The board would not say. */
    NotAnswered,
    /* It reports the version the image carried. */
    Updated,
    /* It reports a version, the image named none to compare against. */
    UpdatedUnnamed,
    /* It came back on something else: the push did not take, or a newer peer
       board pulled it straight back up. */
    DidNotTake,
};

FwVerdict fw_verdict(bool board_answered, uint16_t reported, bool expected_known, uint16_t expected);

}  // namespace deskhop
