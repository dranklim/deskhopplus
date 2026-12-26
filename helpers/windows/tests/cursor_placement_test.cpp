/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include <cstdint>
#include <cstdio>
#include <string>
#include <utility>
#include <vector>

#include "cursor_placement.h"
#include "dh_frame.h"
#include "dh_mouse_layout.h"
#include "dh_place.h"

using deskhop::CursorPlacement;

static int failures;

#define CHECK(condition, message)                                                     \
    do {                                                                              \
        if (!(condition)) {                                                           \
            std::fprintf(stderr, "FAIL cursor placement: %s\n", message);             \
            failures++;                                                               \
        }                                                                             \
    } while (0)

namespace {

struct FakeDesktop {
    bool secure = false;
    bool foreground_available = true;
    bool higher_integrity = false;
    std::string foreground_detail = "pid=42 Taskmgr.exe integrity=0x3000 own=0x2000";
    bool set_succeeds = true;
    std::string set_failure = "was refused (error 5)";
    std::vector<dh_display_rect> displays = {
        {0, 0, 2560, 1440},
        {2560, 0, 2560, 1440},
    };
    size_t primary = 0;
    int32_t cursor_x = 100;
    int32_t cursor_y = 100;
    bool cursor_available = true;
    unsigned set_calls = 0;
    int32_t last_x = 0;
    int32_t last_y = 0;

    CursorPlacement::Platform platform() {
        return CursorPlacement::Platform{
            [this]() { return secure; },
            [this](std::string &detail) {
                if (!foreground_available) return false;
                detail = foreground_detail;
                return higher_integrity;
            },
            [this](int32_t x, int32_t y, std::string &detail) {
                set_calls++;
                last_x = x;
                last_y = y;
                if (!set_succeeds) {
                    detail = set_failure;
                    return false;
                }
                cursor_x = x;
                cursor_y = y;
                return true;
            },
            [this](std::vector<dh_display_rect> &rects, size_t &primary_index) {
                rects = displays;
                primary_index = primary;
                return !rects.empty();
            },
            [this](int32_t &x, int32_t &y) {
                if (!cursor_available) return false;
                x = cursor_x;
                y = cursor_y;
                return true;
            },
        };
    }
};

struct Responses {
    std::vector<std::pair<uint8_t, std::vector<uint8_t>>> items;
};

CursorPlacement make_placement(FakeDesktop &fake, std::vector<std::string> &logs,
                               Responses &responses) {
    return CursorPlacement(
        [&logs](const std::string &line) { logs.push_back(line); },
        [&responses](uint8_t type, const std::vector<uint8_t> &body) {
            responses.items.emplace_back(type, body);
        },
        fake.platform());
}

std::vector<uint8_t> place_body(uint8_t screen, uint8_t chain, uint8_t border,
                                uint16_t position) {
    const dh_place place{screen, chain, border, position};
    std::vector<uint8_t> body(DH_PLACE_BODY_SIZE);
    if (!dh_place_encode(&place, body.data(), body.size())) return {};
    return body;
}

void query_and_check(CursorPlacement &placement, Responses &responses, uint8_t query_id,
                     uint8_t expected_screen, const char *message) {
    const uint8_t query = query_id;
    const size_t before = responses.items.size();
    CHECK(placement.received(DH_MSG_POS_QUERY, &query, 1), "a position query was not handled");
    CHECK(responses.items.size() == before + 1, message);
    const auto &answer = responses.items.back();
    CHECK(answer.first == DH_MSG_POS_RESPONSE, "a position query did not answer with POS_RESPONSE");
    dh_position decoded{};
    CHECK(dh_position_decode(answer.second.data(), answer.second.size(), &decoded),
          "the position answer did not decode");
    CHECK(decoded.query_id == query_id, "the position answer did not echo the query id");
    CHECK(decoded.chain_index == expected_screen,
          "the position answer named the wrong screen");
}

void test_a_normal_placement_places_and_answers_queries() {
    FakeDesktop fake;
    std::vector<std::string> logs;
    Responses responses;
    CursorPlacement placement = make_placement(fake, logs, responses);

    const auto body = place_body(2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 32768);
    CHECK(placement.received(DH_MSG_PLACE, body.data(), body.size()),
          "a PLACE was not handled");
    CHECK(fake.set_calls == 1, "a normal placement did not call SetCursorPos once");
    CHECK(fake.last_x == 2560 && fake.last_y == 720,
          "a normal placement did not target the left edge of screen 2");
    CHECK(responses.items.empty(), "a normal placement sent a refusal");

    query_and_check(placement, responses, 0, 2,
                    "a normal post-placement query was not answered at once");
}

void test_secure_desktop_refuses_and_answers_queries_at_once() {
    FakeDesktop fake;
    fake.secure = true;
    fake.higher_integrity = true;
    std::vector<std::string> logs;
    Responses responses;
    CursorPlacement placement = make_placement(fake, logs, responses);

    const auto body = place_body(2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 32768);
    CHECK(placement.received(DH_MSG_PLACE, body.data(), body.size()),
          "a secure-desktop PLACE was not handled");
    CHECK(fake.set_calls == 0, "a secure-desktop placement still moved the cursor");
    CHECK(responses.items.size() == 1, "a secure-desktop refusal was not sent");
    CHECK(responses.items[0].first == DH_MSG_PLACE_REFUSED,
          "a secure-desktop placement did not answer PLACE_REFUSED");
    CHECK(responses.items[0].second.size() == DH_PLACE_REFUSED_BODY_SIZE &&
              responses.items[0].second[0] == DH_PLACE_REFUSED_SECURE_DESKTOP,
          "a secure-desktop refusal carried the wrong reason");
    CHECK(!logs.empty() && logs.back().find("secure desktop") != std::string::npos,
          "a secure-desktop refusal did not log its reason");
    CHECK(logs.back().find("Taskmgr.exe") != std::string::npos,
          "a secure-desktop refusal did not log the foreground window");

    query_and_check(placement, responses, 0, 1,
                    "a post-refusal query on the secure desktop was not answered at once");
}

void test_a_higher_integrity_foreground_window_refuses_with_its_name() {
    FakeDesktop fake;
    fake.higher_integrity = true;
    std::vector<std::string> logs;
    Responses responses;
    CursorPlacement placement = make_placement(fake, logs, responses);

    const auto body = place_body(2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 32768);
    CHECK(placement.received(DH_MSG_PLACE, body.data(), body.size()),
          "a PLACE over an administrator window was not handled");
    CHECK(fake.set_calls == 0, "a higher-integrity window still let the cursor move");
    CHECK(responses.items.size() == 1 &&
              responses.items[0].first == DH_MSG_PLACE_REFUSED &&
              responses.items[0].second.size() == DH_PLACE_REFUSED_BODY_SIZE &&
              responses.items[0].second[0] == DH_PLACE_REFUSED_HIGHER_INTEGRITY,
          "a higher-integrity refusal did not send PLACE_REFUSED");
    bool named_window = false;
    for (const auto &line : logs)
        if (line.find("Taskmgr.exe") != std::string::npos) named_window = true;
    CHECK(named_window, "the higher-integrity refusal log did not name the front window");

    query_and_check(placement, responses, 0, 1,
                    "a query over an administrator window was not answered at once");
}

void test_an_unknown_monitor_refuses() {
    FakeDesktop fake;
    std::vector<std::string> logs;
    Responses responses;
    CursorPlacement placement = make_placement(fake, logs, responses);

    const auto body = place_body(3, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 32768);
    CHECK(placement.received(DH_MSG_PLACE, body.data(), body.size()),
          "a PLACE for a missing monitor was not handled");
    CHECK(fake.set_calls == 0, "a PLACE for a missing monitor still moved the cursor");
    CHECK(responses.items.size() == 1 &&
              responses.items[0].first == DH_MSG_PLACE_REFUSED &&
              responses.items[0].second.size() == DH_PLACE_REFUSED_BODY_SIZE &&
              responses.items[0].second[0] == DH_PLACE_REFUSED_UNKNOWN_MONITOR,
          "a missing monitor did not send PLACE_REFUSED");
    CHECK(!logs.empty() && logs.back().find("Taskmgr.exe") != std::string::npos,
          "a missing-monitor refusal did not log the foreground window");

    query_and_check(placement, responses, 0, 1,
                    "a query after a missing-monitor refusal was not answered at once");
}

void test_a_refused_or_clamped_cursor_refuses_without_retry() {
    FakeDesktop fake;
    fake.set_succeeds = false;
    std::vector<std::string> logs;
    Responses responses;
    CursorPlacement placement = make_placement(fake, logs, responses);

    const auto body = place_body(2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 32768);
    CHECK(placement.received(DH_MSG_PLACE, body.data(), body.size()),
          "a refused SetCursorPos PLACE was not handled");
    CHECK(fake.set_calls == 1, "a refused SetCursorPos was retried or skipped");
    CHECK(responses.items.size() == 1 &&
              responses.items[0].first == DH_MSG_PLACE_REFUSED &&
              responses.items[0].second.size() == DH_PLACE_REFUSED_BODY_SIZE &&
              responses.items[0].second[0] == DH_PLACE_REFUSED_NOT_MOVED,
          "a failed SetCursorPos did not send PLACE_REFUSED");
    CHECK(!logs.empty() && logs.back().find("Taskmgr.exe") != std::string::npos,
          "a failed SetCursorPos refusal did not log the foreground window");

    fake.set_succeeds = true;
    query_and_check(placement, responses, 0, 1,
                    "a query after a failed SetCursorPos was not answered at once");
    CHECK(fake.set_calls == 1, "answering a query retried the refused placement");

    fake.set_succeeds = false;
    fake.set_failure = "was clamped or did not reach the requested position";
    const auto second = place_body(2, DH_DIRECTION_RIGHT, DH_DIRECTION_LEFT, 32768);
    CHECK(placement.received(DH_MSG_PLACE, second.data(), second.size()),
          "a clamped placement was not handled");
    CHECK(fake.set_calls == 2 && responses.items.size() == 3 &&
              responses.items[2].second[0] == DH_PLACE_REFUSED_NOT_MOVED,
          "a clamped placement did not send PLACE_REFUSED");
}

void test_malformed_placements_and_queries_are_ignored() {
    FakeDesktop fake;
    std::vector<std::string> logs;
    Responses responses;
    CursorPlacement placement = make_placement(fake, logs, responses);

    const uint8_t short_place[] = {1, 2};
    CHECK(placement.received(DH_MSG_PLACE, short_place, sizeof short_place),
          "a short PLACE was not consumed");
    CHECK(fake.set_calls == 0 && responses.items.empty(),
          "a malformed PLACE moved the cursor or answered");
    CHECK(placement.received(DH_MSG_POS_QUERY, nullptr, 0),
          "an empty position query was not consumed");
    CHECK(responses.items.empty(), "a malformed position query was answered");
    CHECK(!placement.received(DH_MSG_ARRIVAL, nullptr, 0),
          "a non-placement frame was claimed by CursorPlacement");
}

void test_a_position_query_is_answered_from_main_when_the_cursor_is_unreadable() {
    FakeDesktop fake;
    fake.cursor_available = false;
    std::vector<std::string> logs;
    Responses responses;
    CursorPlacement placement = make_placement(fake, logs, responses);

    const uint8_t query = 9;
    CHECK(placement.received(DH_MSG_POS_QUERY, &query, 1),
          "a position query with an unreadable cursor was not handled");
    CHECK(responses.items.size() == 1 &&
              responses.items[0].first == DH_MSG_POS_RESPONSE,
          "a position query with an unreadable cursor was not answered");
    dh_position decoded{};
    CHECK(dh_position_decode(responses.items[0].second.data(),
                             responses.items[0].second.size(), &decoded),
          "the main-monitor fallback answer did not decode");
    CHECK(decoded.query_id == query && decoded.chain_index == 1 && decoded.x == 0 &&
              decoded.y == 0,
          "the fallback answer did not name the main monitor");
}

} // namespace

int main() {
    test_a_normal_placement_places_and_answers_queries();
    test_secure_desktop_refuses_and_answers_queries_at_once();
    test_a_higher_integrity_foreground_window_refuses_with_its_name();
    test_an_unknown_monitor_refuses();
    test_a_refused_or_clamped_cursor_refuses_without_retry();
    test_malformed_placements_and_queries_are_ignored();
    test_a_position_query_is_answered_from_main_when_the_cursor_is_unreadable();
    return failures == 0 ? 0 : 1;
}
