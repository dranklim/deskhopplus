/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The config request/answer rules, on any machine (tests/config_service_test.cpp
 * style follows host_sleep_test.cpp). What matters here is that an answer is
 * only ever handed to the request it belongs to: the frames carry a field id
 * and no correlation id, so a late answer to a read that timed out must not be
 * delivered as the value of the read in flight now.
 */

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include "config_service.h"

using deskhop::ConfigService;

static int failures = 0;

#define CHECK(cond, what)                                                    \
    do {                                                                     \
        if (!(cond)) {                                                       \
            ++failures;                                                      \
            std::printf("FAIL %s:%d %s\n", __FILE__, __LINE__, (what));      \
        }                                                                    \
    } while (0)

/* A session the test can inspect: what was sent, and whether sending works. */
struct Wire {
    bool open = true;
    std::vector<std::pair<uint8_t, std::vector<uint8_t>>> sent;
};

static ConfigService::Send sender_for(Wire &wire) {
    return [&wire](uint8_t type, const std::vector<uint8_t> &body) {
        if (!wire.open) return false;
        wire.sent.emplace_back(type, body);
        return true;
    };
}

static std::vector<std::string> logs;

static std::function<void(const std::string &)> logger() {
    return [](const std::string &m) { logs.push_back(m); };
}

static void test_a_read_is_sent_and_its_value_comes_back_to_it() {
    Wire wire;
    struct { int called = 0; uint32_t cookie = 0; ConfigService::Answer answer; } got;
    ConfigService config(sender_for(wire), logger(),
                         [&](uint32_t cookie, const ConfigService::Answer &answer) {
                             got.called++;
                             got.cookie = cookie;
                             got.answer = answer;
                         });

    const uint32_t cookie = config.read(207, 0);
    CHECK(cookie != 0, "a read on an open session was refused");
    CHECK(wire.sent.size() == 1 && wire.sent[0].first == DH_MSG_CFG_GET,
          "a read did not go out as CFG_GET");
    CHECK(wire.sent[0].second.size() == DH_CFG_GET_BODY_SIZE && wire.sent[0].second[0] == 207,
          "a read did not name the field");
    CHECK(config.busy(), "the request in flight is not reported");

    /* The board's answer: field 207, ok, a five-byte value in an eight-byte slot. */
    const uint8_t value[DH_CFG_VALUE_SLOT] = {2, 5, 1, 1, 0, 0, 0, 0};
    uint8_t body[DH_CFG_VALUE_BODY_SIZE] = {0};
    CHECK(dh_cfg_value_encode(207, DH_CFG_OK, value, body, sizeof body), "encoding the answer");
    CHECK(config.received(DH_MSG_CFG_VALUE, body, sizeof body, 10), "a config answer was not claimed");
    CHECK(got.called == 1 && got.cookie == cookie && got.answer.ok, "the answer did not reach its request");
    CHECK(got.answer.value[1] == 5, "the answer did not carry the value");
    CHECK(!config.busy(), "the request is still in flight after its answer");
}

static void test_a_refusal_is_an_answer_too() {
    Wire wire;
    ConfigService config(sender_for(wire), logger(), nullptr);
    /* A named array, not a C compound literal: (const uint8_t[]){5} is a GCC
       extension, and MSVC refuses it (C4576) — CI runs this suite under MSVC. */
    const uint8_t five[1] = {5};
    CHECK(config.write(17, five, sizeof five, 0) != 0, "a write was refused before it was sent");
    CHECK(wire.sent.size() == 1 && wire.sent[0].first == DH_MSG_CFG_SET, "a write did not go out as CFG_SET");
    CHECK(wire.sent[0].second.size() == DH_CFG_SET_BODY_SIZE && wire.sent[0].second[0] == 17 &&
              wire.sent[0].second[1] == 5,
          "a write did not carry the field and its value");
    /* A read-only field: the board says so, and the request is over. */
    const uint8_t ack[DH_CFG_SET_ACK_BODY_SIZE] = {17, DH_CFG_ERR_READONLY};
    CHECK(config.received(DH_MSG_CFG_SET_ACK, ack, sizeof ack, 5), "a write ack was not claimed");
    CHECK(!config.busy(), "a refused write left the request in flight");
}

/* The whole point of the matching rule: an answer for another field, or another
   verb, is not this request's answer. */
static void test_an_answer_for_something_else_is_not_delivered() {
    Wire wire;
    int called = 0;
    ConfigService config(sender_for(wire), logger(),
                         [&](uint32_t, const ConfigService::Answer &) { called++; });

    config.read(207, 0);
    uint8_t body[DH_CFG_VALUE_BODY_SIZE] = {0};
    const uint8_t value[DH_CFG_VALUE_SLOT] = {9, 9, 9, 9, 9, 9, 9, 9};
    dh_cfg_value_encode(208, DH_CFG_OK, value, body, sizeof body);
    config.received(DH_MSG_CFG_VALUE, body, sizeof body, 5);
    CHECK(called == 0, "an answer for another field completed this request");
    CHECK(config.busy(), "an answer for another field ended the request");

    /* A write ack while a read is in flight cannot be the read's answer. */
    const uint8_t ack[DH_CFG_SET_ACK_BODY_SIZE] = {207, DH_CFG_OK};
    config.received(DH_MSG_CFG_SET_ACK, ack, sizeof ack, 6);
    CHECK(called == 0, "a write ack completed a read");
}

static void test_only_one_request_is_in_flight() {
    Wire wire;
    ConfigService config(sender_for(wire), logger(), nullptr);
    CHECK(config.read(1, 0) != 0, "the first read was refused");
    CHECK(config.read(2, 0) == 0, "a second read was accepted while one was in flight");
    CHECK(config.save(0) == 0, "a save was accepted while a read was in flight");
    CHECK(wire.sent.size() == 1, "a refused request still went out");
}

static void test_a_late_answer_is_dropped_and_the_window_ends_it() {
    Wire wire;
    int called = 0;
    ConfigService::Answer last;
    ConfigService config(sender_for(wire), logger(),
                         [&](uint32_t, const ConfigService::Answer &answer) {
                             called++;
                             last = answer;
                         });

    config.read(207, 0);
    config.tick(ConfigService::kAnswerWindowMs - 1);
    CHECK(called == 0, "a request timed out inside its window");
    config.tick(ConfigService::kAnswerWindowMs);
    CHECK(called == 1 && !last.ok, "a request that ran out of time was not failed");
    CHECK(!config.busy(), "a timed-out request is still in flight");

    /* The answer that arrives after the timeout belongs to nothing. */
    config.read(207, 1000);
    uint8_t body[DH_CFG_VALUE_BODY_SIZE] = {0};
    const uint8_t value[DH_CFG_VALUE_SLOT] = {1, 0, 0, 0, 0, 0, 0, 0};
    dh_cfg_value_encode(207, DH_CFG_OK, value, body, sizeof body);
    called = 0;
    config.received(DH_MSG_CFG_VALUE, body, sizeof body, 1010);
    CHECK(called == 1, "the answer to the new request was not delivered");
}

static void test_a_closed_session_refuses_and_ends_what_was_in_flight() {
    Wire wire;
    wire.open = false;
    ConfigService config(sender_for(wire), logger(), nullptr);
    CHECK(config.read(207, 0) == 0, "a read was accepted with no session to send on");

    wire.open = true;
    int called = 0;
    ConfigService::Answer last;
    ConfigService second(sender_for(wire), logger(),
                         [&](uint32_t, const ConfigService::Answer &answer) {
                             called++;
                             last = answer;
                         });
    second.read(207, 0);
    second.session_ended();
    CHECK(called == 1 && !last.ok, "a session end did not fail the request in flight");
    CHECK(!second.busy(), "the request survived the session end");
}

static void test_a_value_longer_than_the_slot_is_refused() {
    Wire wire;
    ConfigService config(sender_for(wire), logger(), nullptr);
    const uint8_t value[DH_CFG_VALUE_SLOT + 1] = {0};
    CHECK(config.write(207, value, sizeof value, 0) == 0, "a value longer than the slot was sent");
    CHECK(wire.sent.empty(), "the refused write was still sent");
}

int main() {
    test_a_read_is_sent_and_its_value_comes_back_to_it();
    test_a_refusal_is_an_answer_too();
    test_an_answer_for_something_else_is_not_delivered();
    test_only_one_request_is_in_flight();
    test_a_late_answer_is_dropped_and_the_window_ends_it();
    test_a_closed_session_refuses_and_ends_what_was_in_flight();
    test_a_value_longer_than_the_slot_is_refused();
    if (failures) {
        std::printf("config_service_test: %d failure(s)\n", failures);
        return 1;
    }
    std::printf("config_service_test: ok\n");
    return 0;
}
