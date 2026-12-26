/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include "cursor_placement.h"

#include <algorithm>
#include <cstdio>
#include <cstring>
#include <utility>
#include <vector>

#include "dh_frame.h"

namespace deskhop {

namespace {

struct DisplayList {
    std::vector<dh_display_rect> rects;
    std::vector<HMONITOR> handles;
};

BOOL CALLBACK collect_monitor(HMONITOR monitor, HDC, LPRECT rect, LPARAM context) {
    auto *list = reinterpret_cast<DisplayList *>(context);
    list->handles.push_back(monitor);
    list->rects.push_back({rect->left, rect->top, rect->right - rect->left,
                           rect->bottom - rect->top});
    return TRUE;
}

bool real_display_snapshot(std::vector<dh_display_rect> &rects, size_t &primary_index) {
    DisplayList displays;
    if (!EnumDisplayMonitors(nullptr, nullptr, collect_monitor,
                             reinterpret_cast<LPARAM>(&displays)) ||
        displays.rects.empty())
        return false;
    const POINT origin{0, 0};
    const HMONITOR primary = MonitorFromPoint(origin, MONITOR_DEFAULTTOPRIMARY);
    const auto it = std::find(displays.handles.begin(), displays.handles.end(), primary);
    primary_index = it == displays.handles.end()
                        ? 0u
                        : static_cast<size_t>(it - displays.handles.begin());
    rects = std::move(displays.rects);
    return true;
}

bool real_secure_desktop_active() {
    HDESK desktop = OpenInputDesktop(0, FALSE, DESKTOP_READOBJECTS);
    if (!desktop) return true;
    CloseDesktop(desktop);
    return false;
}

DWORD process_integrity(HANDLE process) {
    HANDLE token = nullptr;
    if (!OpenProcessToken(process, TOKEN_QUERY, &token)) return 0;
    DWORD size = 0;
    GetTokenInformation(token, TokenIntegrityLevel, nullptr, 0, &size);
    std::vector<uint8_t> storage(size);
    DWORD rid = 0;
    if (size && GetTokenInformation(token, TokenIntegrityLevel, storage.data(), size, &size)) {
        const auto *label =
            reinterpret_cast<const TOKEN_MANDATORY_LABEL *>(storage.data());
        PSID sid = label->Label.Sid;
        rid = *GetSidSubAuthority(sid, static_cast<DWORD>(*GetSidSubAuthorityCount(sid) - 1));
    }
    CloseHandle(token);
    return rid;
}

/* `detail` names the front window's program and integrity level, or says why
   they could not be read: "higher integrity" also covers a process the helper
   cannot open at all, such as a system-owned pop-up, and the log line has to
   tell those apart (#53). */
bool real_foreground_is_higher_integrity(std::string &detail) {
    HWND foreground = GetForegroundWindow();
    if (!foreground) return false;
    DWORD pid = 0;
    GetWindowThreadProcessId(foreground, &pid);
    detail = "pid=" + std::to_string(pid);
    HANDLE foreground_process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if (!foreground_process) {
        detail += " not readable (error " + std::to_string(GetLastError()) + ")";
        return true;
    }
    char image[MAX_PATH] = "";
    DWORD image_len = MAX_PATH;
    if (QueryFullProcessImageNameA(foreground_process, 0, image, &image_len)) {
        const char *base = strrchr(image, '\\');
        detail += std::string(" ") + (base ? base + 1 : image);
    }
    const DWORD foreground_integrity = process_integrity(foreground_process);
    CloseHandle(foreground_process);
    const DWORD own_integrity = process_integrity(GetCurrentProcess());
    /* Hex, as #40's table reads them: 0x2000 is medium, 0x3000 is high. */
    char levels[48];
    snprintf(levels, sizeof levels, " integrity=0x%lx own=0x%lx",
             (unsigned long)foreground_integrity, (unsigned long)own_integrity);
    detail += levels;
    return foreground_integrity == 0 || own_integrity == 0 || foreground_integrity > own_integrity;
}

bool real_set_cursor_and_verify(int32_t x, int32_t y, std::string &detail) {
    SetLastError(0);
    if (!SetCursorPos(x, y)) {
        const DWORD error = GetLastError();
        detail = "was refused (error " + std::to_string(error) + ")";
        return false;
    }
    POINT actual{};
    if (!GetCursorPos(&actual) || actual.x != x || actual.y != y) {
        detail = "was clamped or did not reach the requested position";
        return false;
    }
    return true;
}

bool real_cursor_position(int32_t &x, int32_t &y) {
    POINT cursor{};
    if (!GetCursorPos(&cursor)) return false;
    x = cursor.x;
    y = cursor.y;
    return true;
}

CursorPlacement::Platform default_platform() {
    return CursorPlacement::Platform{
        &real_secure_desktop_active,
        &real_foreground_is_higher_integrity,
        &real_set_cursor_and_verify,
        &real_display_snapshot,
        &real_cursor_position,
    };
}

} // namespace

CursorPlacement::CursorPlacement(
    std::function<void(const std::string &)> log,
    std::function<void(uint8_t, const std::vector<uint8_t> &)> respond)
    : CursorPlacement(std::move(log), std::move(respond), default_platform()) {}

CursorPlacement::CursorPlacement(
    std::function<void(const std::string &)> log,
    std::function<void(uint8_t, const std::vector<uint8_t> &)> respond, Platform platform)
    : log_(std::move(log)), respond_(std::move(respond)), platform_(std::move(platform)) {}

CursorPlacement::~CursorPlacement() = default;

bool CursorPlacement::received(uint8_t type, const uint8_t *body, size_t len) {
    if (type == DH_MSG_POS_QUERY) {
        if (len != DH_POS_QUERY_BODY_SIZE) {
            log_("ignored a malformed cursor position query");
            return true;
        }
        log_("cursor query id=" + std::to_string(body[0]) + " received");
        std::vector<uint8_t> response;
        if (position_body(body[0], response)) respond_(DH_MSG_POS_RESPONSE, response);
        return true;
    }
    if (type != DH_MSG_PLACE) return false;
    dh_place request{};
    if (!dh_place_decode(body, len, &request)) {
        log_("ignored a malformed cursor placement");
        return true;
    }
    last_chain_direction_ = request.chain_direction;
    log_("cursor placement screen=" + std::to_string(request.chain_index) +
         " chain=" + std::to_string(request.chain_direction) +
         " border=" + std::to_string(request.border_direction) +
         " position=" + std::to_string(request.entry_position) + " received");
    dh_place_refused_reason reason = DH_PLACE_REFUSED_UNSPECIFIED;
    if (!place(request, reason)) {
        const dh_place_refusal refusal{static_cast<uint8_t>(reason)};
        std::vector<uint8_t> refused_body(DH_PLACE_REFUSED_BODY_SIZE);
        if (dh_place_refusal_encode(&refusal, refused_body.data(), refused_body.size()))
            respond_(DH_MSG_PLACE_REFUSED, refused_body);
    }
    return true;
}

bool CursorPlacement::place(const dh_place &request, dh_place_refused_reason &reason) {
    std::string foreground;
    const bool higher_integrity =
        platform_.foreground_is_higher_integrity &&
        platform_.foreground_is_higher_integrity(foreground);
    const auto with_foreground = [&foreground](std::string message) {
        if (!foreground.empty())
            message += "; foreground: " + foreground;
        return message;
    };
    if (platform_.secure_desktop_active && platform_.secure_desktop_active()) {
        reason = DH_PLACE_REFUSED_SECURE_DESKTOP;
        log_(with_foreground(
            "cursor placement abandoned while the secure desktop is active"));
        return false;
    }
    if (higher_integrity) {
        reason = DH_PLACE_REFUSED_HIGHER_INTEGRITY;
        log_("cursor placement refused while a higher-integrity window has focus: " + foreground);
        return false;
    }
    POINT wanted{};
    if (!target(request, wanted)) {
        reason = DH_PLACE_REFUSED_UNKNOWN_MONITOR;
        log_(with_foreground(
            "cursor placement named a monitor outside the configured display chain"));
        return false;
    }
    std::string detail;
    if (!platform_.set_cursor_and_verify ||
        !platform_.set_cursor_and_verify(wanted.x, wanted.y, detail)) {
        reason = DH_PLACE_REFUSED_NOT_MOVED;
        log_(with_foreground("cursor placement refused: " + detail));
        return false;
    }
    log_("cursor placement applied x=" + std::to_string(wanted.x) +
         " y=" + std::to_string(wanted.y));
    return true;
}

bool CursorPlacement::target(const dh_place &request, POINT &point) {
    std::vector<dh_display_rect> rects;
    size_t primary_index = 0;
    if (!platform_.display_snapshot || !platform_.display_snapshot(rects, primary_index))
        return false;
    dh_place_point target_point{};
    if (!dh_place_target(&request, rects.data(), rects.size(), primary_index, &target_point))
        return false;
    point.x = target_point.x;
    point.y = target_point.y;
    return true;
}

bool CursorPlacement::position_body(uint8_t query_id, std::vector<uint8_t> &body) {
    dh_position position{query_id, 1, 0, 0};
    bool resolved = false;
    if (last_chain_direction_ && platform_.display_snapshot && platform_.cursor_position) {
        std::vector<dh_display_rect> rects;
        size_t primary_index = 0;
        int32_t cursor_x = 0;
        int32_t cursor_y = 0;
        if (platform_.display_snapshot(rects, primary_index) &&
            platform_.cursor_position(cursor_x, cursor_y)) {
            size_t current_index = rects.size();
            for (size_t i = 0; i < rects.size(); ++i) {
                const dh_display_rect &rect = rects[i];
                if (cursor_x >= rect.x && cursor_x < rect.x + rect.width &&
                    cursor_y >= rect.y && cursor_y < rect.y + rect.height) {
                    current_index = i;
                    break;
                }
            }
            uint8_t chain_index = 0;
            if (current_index != rects.size()) {
                for (size_t index = 1; index <= std::min<size_t>(rects.size(), 255); index++) {
                    dh_place request{static_cast<uint8_t>(index), *last_chain_direction_, 4, 0};
                    dh_place_point point{};
                    if (dh_place_target(&request, rects.data(), rects.size(), primary_index,
                                        &point) &&
                        point.display_index == current_index) {
                        chain_index = static_cast<uint8_t>(index);
                        break;
                    }
                }
            }
            if (chain_index != 0) {
                const dh_display_rect &rect = rects[current_index];
                const auto normalized = [](int32_t value, int32_t start, int32_t size) -> uint16_t {
                    if (size <= 1) return 0;
                    const int64_t offset =
                        std::clamp<int64_t>((int64_t)value - start, 0, size - 1);
                    return static_cast<uint16_t>((offset * 65535 + (size - 1) / 2) /
                                                 (size - 1));
                };
                position = dh_position{query_id, chain_index,
                                       normalized(cursor_x, rect.x, rect.width),
                                       normalized(cursor_y, rect.y, rect.height)};
                resolved = true;
            }
        }
    }
    /* A query is always answered, even when the cursor cannot be read (the
       secure desktop): fall back to the main monitor's top-left corner, so
       the board never waits on a reply that will not come (#324). */
    log_("cursor response id=" + std::to_string(query_id) +
         " screen=" + std::to_string(position.chain_index) +
         " x=" + std::to_string(position.x) + " y=" + std::to_string(position.y) + " built" +
         (resolved ? "" : " (main monitor fallback)"));
    body.resize(DH_POSITION_BODY_SIZE);
    return dh_position_encode(&position, body.data(), body.size());
}

} // namespace deskhop
