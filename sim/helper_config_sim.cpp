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
#include "sim_hw.h"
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

    /* Time goes by with nothing to answer: what the main loop's tick does after
       the answer window, so a dropped frame cannot wedge the next question. */
    void expire() { service.tick(now += ConfigService::kAnswerWindowMs + 1); }
    bool busy() const { return service.busy(); }

    /* The service buttons: one byte in, the status word out. */
    const Delivery &ask_which(uint8_t which) {
        delivery.arrived = false;
        reply_length = -1;
        last_send_sent = false;
        last_cookie = service.service(which, now += 10);
        const uint32_t cookie = last_cookie;
        if (cookie == 0)
            return unanswered();
        deliver();
        return delivery;
    }

    /* One cursor-trace question: metadata, or one six-byte half. */
    const Delivery &ask_trace(uint8_t index, uint8_t half) {
        delivery.arrived = false;
        reply_length = -1;
        last_send_sent = false;
        last_cookie = service.trace(index, half, now += 10);
        const uint32_t cookie = last_cookie;
        if (cookie == 0)
            return unanswered();
        deliver();
        return delivery;
    }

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

    /* The firmware image, a frame at a time: the begin names the whole image,
       the pages carry whole 256-byte pages from offset, and the finish asks the
       board to check its CRC and restart into it. */
    const Delivery &image_begin(uint32_t total) {
        delivery.arrived = false;
        reply_length = -1;
        last_send_sent = false;
        last_cookie = service.image_begin(total, now += 10);
        const uint32_t cookie = last_cookie;
        if (cookie == 0)
            return unanswered();
        deliver();
        return delivery;
    }

    const Delivery &image_pages(uint32_t offset, const std::vector<uint8_t> &data) {
        delivery.arrived = false;
        reply_length = -1;
        last_send_sent = false;
        last_cookie = service.image_data(offset, data.data(), data.size(), now += 10);
        const uint32_t cookie = last_cookie;
        if (cookie == 0)
            return unanswered();
        deliver();
        return delivery;
    }

    const Delivery &image_finish() {
        delivery.arrived = false;
        reply_length = -1;
        last_send_sent = false;
        last_cookie = service.image_finish(now += 10);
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

/* ====================================================================== *
 *   The firmware image, pushed over the session (0x1C / 0x1D)
 * ====================================================================== */

constexpr uint32_t kImageSize = 256u * 1024u;
constexpr uint32_t kImagePage = 256u;
/* Fifteen: 3840 bytes plus the seven-byte head fits the session's 4 KB
   payload limit, which is what the helper sends (main.cpp). */
constexpr uint32_t kPagesPerFrame = 15u;

/* A whole image the test can recognise byte for byte: every page differs from
   every other, so a page written at the wrong offset is visible. */
std::vector<uint8_t> test_image(uint8_t salt = 0) {
    std::vector<uint8_t> image(kImageSize, 0);
    for (uint32_t page = 0; page < kImageSize / kImagePage; ++page)
        for (uint32_t i = 0; i < kImagePage; ++i)
            image[page * kImagePage + i] = (uint8_t)((page * 7u + i * 3u + salt) & 0xff);
    return image;
}

/* Sends the image from `from` on, page by page, and says how far the board
   says it has got. */
uint32_t push_all(Board &board, const std::vector<uint8_t> &image, uint32_t from = 0) {
    const uint32_t chunk = kPagesPerFrame * kImagePage;
    uint32_t at = from;
    for (; at + chunk <= image.size(); at += chunk) {
        const std::vector<uint8_t> frame(image.begin() + at, image.begin() + at + chunk);
        const Delivery &answer = board.image_pages(at, frame);
        if (!answer.arrived || !answer.answer.ok)
            return 0xffffffffu;
        /* The answer says where the board is now: the next page it wants. */
        if (ConfigService::image_offset_of(answer.answer) != at + chunk)
            return 0xfffffffeu;
        if (answer.answer.ok && at + chunk == image.size())
            return at + chunk;
    }
    /* A tail that is not a whole frame: sent as what is left, which for this
       image is nothing — 256 KB is 64 whole frames of 4 KB. */
    if (at < image.size()) {
        const std::vector<uint8_t> frame(image.begin() + at, image.end());
        const Delivery &answer = board.image_pages(at, frame);
        if (!answer.arrived || !answer.answer.ok)
            return 0xffffffffu;
        return ConfigService::image_offset_of(answer.answer);
    }
    return at;
}

void run_image_push(Board &board) {
    const std::vector<uint8_t> image = test_image();

    /* The begin: the board takes the 256 KB it is told about and stands at 0. */
    const Delivery &begun = board.image_begin(kImageSize);
    check(begun.arrived && begun.answer.ok, "the board takes the begin for a whole image");
    check(ConfigService::image_offset_of(begun.answer) == 0,
          "after the begin the board is at offset 0");

    /* A begin that names some other length is refused: the image the board holds
       is one size, and half of another is not it. */
    const Delivery &short_begin = board.image_begin(kImageSize / 2);
    check(short_begin.arrived && !short_begin.answer.ok, "a begin for half an image is refused");

    /* Pages: sixteen at a time, the answer carrying the offset the board wants
       next — so the push is the board's own account of it, not a count here. */
    check(board.image_begin(kImageSize).answer.ok, "the push begins again");
    const uint32_t chunk = kPagesPerFrame * kImagePage;
    const std::vector<uint8_t> first(image.begin(), image.begin() + chunk);
    const Delivery &first_answer = board.image_pages(0, first);
    check(first_answer.arrived && first_answer.answer.ok, "the first frame of pages is written");
    check(ConfigService::image_offset_of(first_answer.answer) == chunk,
          "and the board asks for the page after the last one it wrote");

    /* A frame that skips ahead is refused, and the answer says where to carry
       on from rather than leaving the helper to guess. */
    const Delivery &skipped = board.image_pages(chunk * 3, first);
    check(skipped.arrived && !skipped.answer.ok && skipped.answer.status == DH_CFG_ERR_OUT_OF_ORDER,
          "a frame that skips pages is refused as out of order");
    check(ConfigService::image_offset_of(skipped.answer) == chunk,
          "and its answer repeats the offset the board is really at");

    /* The rest of the image, and the finish: the board compares the CRC of what
       arrived with the CRC of what it wrote, and restarts into it. */
    check(push_all(board, image, chunk) == kImageSize, "the rest of the image goes in clean");
    const Delivery &finished = board.image_finish();
    check(finished.arrived && finished.answer.ok, "the finish is accepted for a whole image");
    check(ConfigService::image_offset_of(finished.answer) == kImageSize,
          "the finish reports the image as complete");
    check(!sim_helper_image_dirty(), "and the image is no longer half-written");
    check(sim_helper_reboot_requested(), "the board asks to restart into it");

    /* The flash now holds the image, page for page, where the firmware's own
       page writer put it. */
    const uint8_t *flash = sim_flash();
    bool same = std::memcmp(flash, image.data(), kImageSize) == 0;
    check(same, "the flash holds the image that was pushed, byte for byte");

    /* What arrived is not what ended up in flash → the finish says so, and the
       board starts over rather than rebooting into an image it cannot vouch
       for. The case is a write that did not take, so the byte is flipped in the
       flash after the page went in. */
    check(board.image_begin(kImageSize).answer.ok, "a second push begins");
    check(push_all(board, image) == kImageSize, "the second push writes every page");
    sim_flash()[1000] ^= 0xff;
    const Delivery &mismatch = board.image_finish();
    check(mismatch.arrived && !mismatch.answer.ok && mismatch.answer.status == DH_CFG_ERR_CHECKSUM,
          "a finish whose CRC does not add up is refused");
    check(ConfigService::image_offset_of(mismatch.answer) == 0,
          "and the board is back at page 0, ready to be sent the image again");
    check(sim_helper_image_dirty(), "the image is still half-written after a mismatch");

    /* Sending it again works: the retry is the repair, as it is for a pull. */
    check(board.image_begin(kImageSize).answer.ok, "the retry begins");
    check(push_all(board, image) == kImageSize, "the good image goes in");
    const Delivery &second = board.image_finish();
    check(second.arrived && second.answer.ok, "and the retry's finish is accepted");
    check(!sim_helper_image_dirty(), "the image is whole again");

    /* A push that arrives while the peer board is being pulled, or while the
       host is writing the disk, is refused: two writers on one image is what
       #104 was. */
    sim_helper_force_upgrade(1 /* FW_UPGRADE_SOURCE_PULL */);
    const Delivery &busy = board.image_begin(kImageSize);
    check(busy.arrived && !busy.answer.ok && busy.answer.status == DH_CFG_ERR_BUSY,
          "a push is refused while another transport is writing the image");
    sim_helper_clear_upgrade();

    /* And a page that arrives with no push of ours running is not written. */
    const Delivery &orphan = board.image_pages(0, first);
    check(orphan.arrived && !orphan.answer.ok && orphan.answer.status == DH_CFG_ERR_NOT_PUSHING,
          "a page with no push behind it is refused");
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

    /* The four service buttons, which the drive's page sends as vendor packets
       and the board only takes in config mode. Over the session they are one
       frame with a byte in it, and what they change has to be the board's own
       state — not a word the helper was told. */
    const Delivery &blinked = board.ask_which(DH_CFG_SERVICE_BLINK);
    check(blinked.arrived && blinked.answer.ok, "the board takes a blink over the session");
    check(sim_helper_blinked(), "and the blink is the LED's own queue, not a word the helper is given");

    const Delivery &booted = board.ask_which(DH_CFG_SERVICE_BOOTSEL);
    check(booted.arrived && booted.answer.ok, "and a bootloader request over the session");
    check(sim_helper_bootsel_requested(),
          "and it is the board's own BOOTSEL request, the one the Bootloader button makes");

    const Delivery &nonsense = board.ask_which(9);
    check(nonsense.arrived && nonsense.answer.status == DH_CFG_ERR_UNKNOWN_FIELD,
          "a service the board does not know is answered, and refused with its reason");

    /* A service frame with no service byte: the frame has a body shape, so the
       board says the body is the wrong length rather than dropping the frame and
       leaving the page waiting out its window. */
    const uint8_t no_service[1] = {0};
    uint8_t short_type = 0, short_reply[32];
    size_t short_length = 0;
    const int short_body = sim_helper_ask(DH_MSG_CFG_SERVICE, no_service, 0);
    check(short_body > 0 &&
              sim_helper_reply(&short_type, short_reply, sizeof short_reply, &short_length) &&
              short_type == DH_MSG_CFG_SERVICE_ACK && short_reply[0] == DH_CFG_ERR_BAD_LENGTH,
          "a CFG_SERVICE with no service byte is answered as a bad length");

    /* The cursor trace, which the drive's page reads one six-byte half at a
       time. The metadata says how many records there are; each record is two
       halves that join up into one the page can render. */
    const Delivery &meta = board.ask_trace(0xff, 0);
    check(meta.arrived && meta.answer.ok, "the board answers a trace metadata question over the session");
    const uint8_t records = meta.answer.value[1];
    check(meta.answer.value[0] == 0xff && records > 0,
          "and it says how many records the trace holds — a boot record at least");
    /* Copied, not referenced: the harness hands out one Delivery, so two
       references would be the same answer twice. */
    const Delivery low = board.ask_trace(0, 0);
    const Delivery high = board.ask_trace(0, 1);
    check(low.arrived && low.answer.ok && high.arrived && high.answer.ok,
          "and one record comes back as its two halves");
    check(low.answer.value[0] == 0 && low.answer.value[1] == 0 &&
              high.answer.value[0] == 0 && high.answer.value[1] == 1,
          "each half says which record and which half it is");
    check(low.answer.value[2] != 0 || low.answer.value[3] != 0 || low.answer.value[4] != 0,
          "and the halves carry the record's own bytes, not zeroes");
    /* A record the trace never reached: nothing to answer with, so nothing is
       said at all — the page asks only for indices the metadata gave it, and the
       helper times that question out rather than sitting with it in flight. */
    check(board.ask_trace(200, 0).arrived == false,
          "a trace record past the end is not answered with a made-up one");
    board.expire();
    check(board.busy() == false, "and the helper's question times out instead of staying in flight");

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

    /* The firmware image, over the same session: the pages land in the
       simulated flash where the board's own page writer puts them, and the CRC
       it checks at the finish is the one it takes over the flash it just
       wrote. */
    run_image_push(board);

    /* The wipe last: it takes the pairing this session is keyed on, and the
       settings the checks above read back. */
    const Delivery &wiped = board.ask_which(DH_CFG_SERVICE_WIPE);
    check(wiped.arrived && wiped.answer.ok, "the board takes a wipe over the session");
    check(!sim_helper_paired(), "and the pairing is gone: the wipe is the board's own, not a promise");

    sim_helper_capture(false);
    return failures;
}
