/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
/*
 * Config over the helper session: one field per frame (CFG_GET / CFG_SET /
 * CFG_SAVE, docs/protocol.md 0x12-0x19).
 *
 * The frames carry the field's id and no correlation id of their own, so the
 * rule here is one request in flight at a time and an answer that has to match
 * the request in flight — its type and its id both — before anybody is told.
 * A reply that does not match is a late answer to a request that already timed
 * out, and completing the current request with it would put one field's value
 * in another field's box.
 *
 * No Win32 here: the answers are delivered to a callback the main loop can
 * call from anywhere, and tests/config_service_test.cpp drives the rules on any
 * machine.
 */

#include <array>
#include <cstdint>
#include <functional>
#include <string>
#include <vector>

#include "dh_config_frame.h"
#include "dh_frame.h"

namespace deskhop {

class ConfigService {
  public:
    struct Answer {
        bool ok = false;
        dh_cfg_status status = DH_CFG_ERR_REFUSED;
        std::array<uint8_t, DH_CFG_VALUE_SLOT> value{};
    };

    /* Sends one frame to the board. False when there is no session to send on. */
    using Send = std::function<bool(uint8_t type, const std::vector<uint8_t> &body)>;
    /* Delivers the answer to the request the cookie was given for, once. */
    using Done = std::function<void(uint32_t cookie, const Answer &answer)>;

    /* How long a request may wait for its answer. The board answers a frame in
       the next couple of reports; this is long enough for a report lost and
       bridged (ADR-0012) and short enough that a page is not left hanging. */
    static constexpr uint32_t kAnswerWindowMs = 500;

    ConfigService(Send send, std::function<void(const std::string &)> log, Done done);

    /* Each returns the cookie its answer will carry, or 0 when nothing was
       sent: no session, a request already in flight, or a value too long for
       the slot the frames carry. */
    uint32_t read(uint8_t id, uint32_t now_ms);
    uint32_t write(uint8_t id, const uint8_t *value, size_t len, uint32_t now_ms);
    uint32_t save(uint32_t now_ms);
    /* One of DH_CFG_SERVICE_*: the service buttons the drive's page sends as
       vendor packets, which the board only takes in config mode. */
    uint32_t service(uint8_t service, uint32_t now_ms);
    /* One cursor-trace half (or the metadata, index 0xff). The answer is the
       page's own eight bytes in `value`. */
    uint32_t trace(uint8_t index, uint8_t half, uint32_t now_ms);

    /*
     * The firmware image (0x1C / 0x1D): the helper hands the board the image it
     * was given, a run of whole pages per frame, and the board writes it over
     * the image it is running with the page writer and the CRC the other two
     * transports use. `len` must be a whole number of 256-byte pages.
     *
     * The answer to every one of these carries the offset the board is now at —
     * the address of the next page it wants — so a helper never has to guess
     * what was written: `image_offset_of` reads it back out.
     */
    uint32_t image_begin(uint32_t total, uint32_t now_ms);
    uint32_t image_data(uint32_t offset, const uint8_t *data, size_t len, uint32_t now_ms);
    uint32_t image_finish(uint32_t now_ms);

    /* Where the board's image stands after an answer, and which kind it was for. */
    static uint32_t image_offset_of(const Answer &answer);
    static uint8_t image_kind_of(const Answer &answer);

    /* A frame from the board. True when it was a config reply — answered or
       stale — so the caller stops looking at it. */
    bool received(uint8_t type, const uint8_t *body, size_t len, uint32_t now_ms);

    /* Call from the loop: ends the request in flight when its answer is late. */
    void tick(uint32_t now_ms);

    /* The session ended: whatever is in flight can never be answered. */
    void session_ended();

    bool busy() const { return in_flight_; }

  private:
    enum class Verb { Read, Write, Save, Service, Trace, Image };

    void finish(const Answer &answer);
    void send_failure(uint32_t cookie, const std::string &why);

    Send send_;
    std::function<void(const std::string &)> log_;
    Done done_;

    bool in_flight_ = false;
    uint32_t cookie_ = 0;
    uint32_t next_cookie_ = 1;
    Verb verb_ = Verb::Read;
    /* Which image kind is in flight: the answer echoes it, so that is what a
       late answer to an earlier kind has to match. */
    uint8_t kind_ = 0;
    uint8_t id_ = 0;
    uint32_t deadline_ = 0;
};

} // namespace deskhop
