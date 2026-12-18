/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The helper's own config code, talking to the board's own handler.
 *
 * ConfigService is the class the Windows helper runs its config page on
 * (helpers/windows/src/config_service.cpp): it builds the frames, keeps one
 * request in flight, and delivers the board's answer. Here it is linked into
 * the host harness, and the "session" it sends on is sim_helper_ask — which
 * calls the firmware's channel_lifecycle_config_frame, the function the board
 * runs when a CFG_* frame arrives on a live session.
 *
 * So this is the whole request the user makes from the config page, through
 * both sides' real code, minus the sealing and the USB port. It runs on a board
 * whose configuration came over from an earlier firmware, which is the state a
 * user is in the first time they open the page after an upgrade.
 */

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include "config_service.h"
#include "dh_config_frame.h"
#include "dh_frame.h"

extern "C" {
#include "sim_helper.h"
}

namespace {

using deskhop::ConfigService;

constexpr uint8_t kJumpThreshold = 77;      /* UINT16, carried over from v15 */
constexpr uint8_t kScreenCountA = 11;       /* UINT32, carried over */
constexpr uint8_t kScreen2WidthA = 170;     /* UINT16, unset in the old layout */
constexpr uint8_t kScreensaverIdleA = 21;   /* UINT64, 7 of its 8 bytes on the wire */
constexpr uint8_t kFirmwareVersion = 78;    /* read-only */
constexpr uint8_t kNotAField = 250;

struct Delivery {
    bool arrived = false;
    ConfigService::Answer answer;
};

struct Board {
    ConfigService service;
    Delivery delivery;
    bool sent = false;

    Board()
        : service(
              [this](uint8_t type, const std::vector<uint8_t> &body) {
                  /* The board answers an instant after the frame arrives, but
                     not inside the send: ConfigService has not recorded the
                     request as in flight yet. Keep the reply for the harness
                     to hand back. */
                  reply_length = sim_helper_ask(type, body.data(), body.size());
                  last_send_sent = true;
                  return true;
              },
              [](const std::string &message) { std::fprintf(stderr, "helper: %s\n", message.c_str()); },
              [this](uint32_t, const ConfigService::Answer &answer) {
                  delivery.arrived = true;
                  delivery.answer = answer;
              }) {}

    int reply_length = -1;
    bool last_send_sent = false;
    uint32_t last_cookie = 0;

    /* What the session does on the helper end: the reply frame comes in and
       the service decides whether it belongs to the request in flight. */
    void deliver() {
        if (reply_length < 0)
            return;
        uint8_t type = 0, body[32];
        size_t length = 0;
        if (sim_helper_reply(&type, body, sizeof body, &length))
            service.received(type, body, length, now);
    }

    uint32_t now = 0;

    /* Each request is: ask, then hand the answer back. Returns the answer; ok
       is false when the board said nothing, or refused. */
    const Delivery &read(uint8_t id) {
        delivery.arrived = false;
        reply_length = -1;
        last_send_sent = false;
        last_cookie = service.read(id, now += 10);
        const uint32_t cookie = last_cookie;
        if (cookie == 0)
            return unanswered();
        deliver();
        return delivery;
    }

    const Delivery &write(uint8_t id, const uint8_t *value, size_t length) {
        delivery.arrived = false;
        reply_length = -1;
        last_send_sent = false;
        last_cookie = service.write(id, value, length, now += 10);
        const uint32_t cookie = last_cookie;
        if (cookie == 0)
            return unanswered();
        deliver();
        return delivery;
    }

    const Delivery &save() {
        delivery.arrived = false;
        reply_length = -1;
        last_send_sent = false;
        last_cookie = service.save(now += 10);
        const uint32_t cookie = last_cookie;
        if (cookie == 0)
            return unanswered();
        deliver();
        return delivery;
    }

    static const Delivery &unanswered() {
        static Delivery none;
        none.arrived = false;
        none.answer = ConfigService::Answer{};
        return none;
    }
};

int failures;

void check(bool ok, const char *what) {
    sim_helper_note_check();
    if (!ok) {
        failures++;
        std::fprintf(stderr, "FAIL: %s\n", what);
    }
}

uint16_t state_u16(uint8_t id) {
    uint8_t value[8] = {0}, length = 0;
    if (!sim_helper_state(id, value, &length) || length < 2)
        return 0xffff;
    uint16_t out = 0;
    std::memcpy(&out, value, sizeof out);
    return out;
}

uint32_t value_u32(const ConfigService::Answer &answer) {
    uint32_t out = 0;
    std::memcpy(&out, answer.value.data(), sizeof out);
    return out;
}

uint16_t value_u16(const ConfigService::Answer &answer) {
    uint16_t out = 0;
    std::memcpy(&out, answer.value.data(), sizeof out);
    return out;
}

} // namespace

int helper_config_sim_checks(void) {
    sim_helper_capture(true);
    Board board;

    /* What the upgrade carried over, asked the way the config page asks. */
    const Delivery &jump = board.read(kJumpThreshold);
    check(jump.arrived && jump.answer.ok, "the helper reads a setting the earlier firmware stored");
    check(jump.arrived && value_u16(jump.answer) == 1234,
          "and the value is the one the old configuration held, not a default");

    const Delivery &count = board.read(kScreenCountA);
    check(count.arrived && count.answer.ok && value_u32(count.answer) == 4,
          "the screen count the old firmware stored is what the helper is told");

    const Delivery &screen2 = board.read(kScreen2WidthA);
    check(screen2.arrived && screen2.answer.ok && value_u16(screen2.answer) == 0,
          "a screen the old firmware knew nothing about reads as unset, not as garbage");

    /* The page's own edit: screen 2 of output A is 1920 wide. */
    const uint16_t width = 1920;
    const uint8_t width_bytes[2] = {(uint8_t)(width & 0xff), (uint8_t)(width >> 8)};
    const Delivery &written = board.write(kScreen2WidthA, width_bytes, sizeof width_bytes);
    check(written.arrived && written.answer.ok, "the board accepts a write over the helper's session");
    check(state_u16(kScreen2WidthA) == 1920,
          "and the setting is the board's own state now, not just an answer");

    /* A seven-byte value: the screensaver timer is 64 bits wide and the frames
       carry seven of them, the longest field the map has. */
    uint8_t idle[7] = {0x40, 0x42, 0x0f, 0x00, 0x00, 0x00, 0x00};
    const Delivery &timer = board.write(kScreensaverIdleA, idle, sizeof idle);
    check(timer.arrived && timer.answer.ok, "a seven-byte field goes over the session whole");

    /* The refusals: a field that is not in the map, and one that is read-only. */
    uint8_t one[1] = {1};
    const Delivery &unknown = board.write(kNotAField, one, sizeof one);
    check(unknown.arrived && unknown.answer.status == DH_CFG_ERR_UNKNOWN_FIELD,
          "a write to a field that does not exist is answered, and refused, rather than dropped");
    const Delivery &readonly = board.write(kFirmwareVersion, one, sizeof one);
    check(readonly.arrived && readonly.answer.status == DH_CFG_ERR_READONLY,
          "a write to a read-only field is refused with the reason the page needs");

    const Delivery &unknown_read = board.read(kNotAField);
    check(unknown_read.arrived && unknown_read.answer.status == DH_CFG_ERR_UNKNOWN_FIELD,
          "a read of a field that does not exist says so instead of answering zero");

    /* The value slot is one fixed width on this protocol: a field is written at
       its own length out of it. So the length a write carries is the page's
       business — and these are the two things that follow. A value longer than
       the slot is refused before it is sent; a shorter one is padded with
       zeros and written at the field's length, which is a wrong setting rather
       than a short write. (DH_CFG_ERR_BAD_LENGTH, status 3, cannot be reached
       from here: it takes a field longer than the slot, which the field map
       has none of — tests/config_frame_test.c covers that one.) */
    const uint8_t too_long[9] = {1, 2, 3, 4, 5, 6, 7, 8, 9};
    const Delivery &rejected = board.write(kScreen2WidthA, too_long, sizeof too_long);
    check(board.last_cookie == 0 && !rejected.arrived && !board.last_send_sent,
          "a value longer than the slot is refused by the helper, and nothing goes on the wire");

    const uint8_t short_value[1] = {0x81};
    const Delivery &short_write = board.write(kScreen2WidthA, short_value, sizeof short_value);
    check(short_write.arrived && short_write.answer.ok && state_u16(kScreen2WidthA) == 0x0081,
          "a short value is padded with zeros and written at the field's own length");
    /* Put the width back the way the page writes it. */
    const Delivery &restored = board.write(kScreen2WidthA, width_bytes, sizeof width_bytes);
    check(restored.arrived && restored.answer.ok && state_u16(kScreen2WidthA) == 1920,
          "and a write of the field's own length is what the page really sends");

    /* A frame that does not even say which field it is about: there is nothing
       to answer, so the board says nothing at all — which is what the page's
       fail-fast has to cope with. */
    const uint8_t none[1] = {0};
    check(sim_helper_ask(DH_MSG_CFG_GET, none, 0) < 0, "a GET with no id is dropped, not answered");
    check(sim_helper_ask(DH_MSG_CFG_SET, none, 1) < 0, "a SET too short to hold an id is dropped too");

    /* The Save the board will not carry out: a hotkey table that cannot be read
       is not one to store. Nothing may reach the flash. */
    const uint32_t flash_before = sim_helper_flash_checksum();
    sim_helper_break_hotkeys(true);
    const Delivery &refused = board.save();
    check(refused.arrived && refused.answer.status == DH_CFG_ERR_REFUSED,
          "a Save on a board whose hotkey table cannot be read is refused, with the reason");
    check(sim_helper_flash_checksum() == flash_before,
          "and a refused Save writes nothing to the flash");
    sim_helper_break_hotkeys(false);
    const Delivery &saved_again = board.save();
    check(saved_again.arrived && saved_again.answer.ok,
          "put the table back and the same Save goes through");

    /* The page's Save: the board writes its flash. */
    const Delivery &saved = board.save();
    check(saved.arrived && saved.answer.ok, "the helper's Save is a Save the board carries out");

    /* And after a reboot the new value is the configuration, at this
       firmware's version — the first Save after an upgrade is what does that. */
    sim_boot();
    const Delivery &after = board.read(kScreen2WidthA);
    check(after.arrived && after.answer.ok && value_u16(after.answer) == 1920,
          "the setting the helper wrote is still there after the reboot");
    const Delivery &jump_after = board.read(kJumpThreshold);
    check(jump_after.arrived && value_u16(jump_after.answer) == 1234,
          "and so is the setting the earlier firmware wrote — so the board read the "
          "flash the helper's Save wrote, not a default");

    sim_helper_capture(false);
    return failures;
}
