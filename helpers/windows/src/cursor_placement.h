/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once

#include <windows.h>

#include <cstddef>
#include <cstdint>
#include <functional>
#include <optional>
#include <string>
#include <vector>

#include "dh_place.h"

namespace deskhop {

class CursorPlacement {
  public:
    /* The Win32 calls behind a placement and a position readback, injected so
       tests can exercise every refusal path and fallback without a desktop. */
    struct Platform {
        std::function<bool()> secure_desktop_active;
        std::function<bool(std::string &)> foreground_is_higher_integrity;
        std::function<bool(int32_t x, int32_t y, std::string &)> set_cursor_and_verify;
        std::function<bool(std::vector<dh_display_rect> &, size_t &)> display_snapshot;
        std::function<bool(int32_t &, int32_t &)> cursor_position;
    };

    CursorPlacement(std::function<void(const std::string &)> log,
                    std::function<void(uint8_t, const std::vector<uint8_t> &)> respond);
    CursorPlacement(std::function<void(const std::string &)> log,
                    std::function<void(uint8_t, const std::vector<uint8_t> &)> respond,
                    Platform platform);
    ~CursorPlacement();

    bool received(uint8_t type, const uint8_t *body, size_t len);

  private:
    bool place(const dh_place &request, dh_place_refused_reason &reason);
    bool target(const dh_place &request, POINT &point);
    bool position_body(uint8_t query_id, std::vector<uint8_t> &body);

    std::function<void(const std::string &)> log_;
    std::function<void(uint8_t, const std::vector<uint8_t> &)> respond_;
    Platform platform_;
    std::optional<uint8_t> last_chain_direction_;
};

} // namespace deskhop
