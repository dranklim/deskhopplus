/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
/*
 * What the helper's local HTTP API accepts and what it answers, as text in and
 * text out — no sockets, no threads, no windows.h, so the shape of the API is
 * tested on any machine (tests/config_api_test.cpp).
 *
 * The page the helper serves is the config page itself (webconfig: the same
 * page the config drive carries, with helper_transport.js in place of WebHID),
 * and this is the whole of the translation from its requests to the CFG_* frames
 * the board answers (docs/protocol.md 0x12-0x19):
 *
 *   GET  /                    the page
 *   GET  /api/state           whether the helper has its board, in JSON
 *   POST /api/close           the page is gone: put the socket away (the helper
 *                             serves the page only while it is being used)
 *   POST /api/field?id=N      one field's value
 *   POST /api/field?id=N&value=B0,B1,...   write one field
 *   POST /api/save            write the config to flash
 *   POST /api/service?cmd=N   one of DH_CFG_SERVICE_*: the service buttons the
 *                             drive's page sends as vendor packets
 *   POST /api/trace?index=N&half=H   one cursor-trace half (index 255 = metadata)
 *
 * Query parameters rather than a JSON body: the request side is then splitting
 * on '&' and '=', which cannot be half-parsed, and the answer side is the only
 * place JSON is written.
 */

#include <cstdint>
#include <optional>
#include <string>
#include <vector>

#include "dh_config_frame.h"

namespace deskhop {

struct ApiRequest {
    std::string method;
    std::string target; /* path and query, as it arrived */
    std::string body;
};

struct ApiAction {
    enum class Kind { Page, State, Close, Read, Write, Save, Service, Trace, NotFound, BadRequest };

    Kind kind = Kind::NotFound;
    uint8_t id = 0;
    /* The cursor trace's second byte: which half of the record. */
    uint8_t half = 0;
    std::vector<uint8_t> value;
    /* Why a request was refused, for the log and for the page. */
    std::string detail;
};

/* A request line and body, parsed into what to do about it. */
ApiAction config_api_parse(const ApiRequest &request);

/* The answer to a read, a write or a save. `status` is the board's own. */
std::string config_api_answer(dh_cfg_status status, const std::vector<uint8_t> &value);

/* Refusals the helper itself makes — a page that could not parse the request,
   a port that is not the helper's. */
std::string config_api_refusal(const std::string &detail);

/* {"connected":0} or 1: whether the helper has a session to ask on. */
std::string config_api_state(bool connected);

/* What a `value=` parameter holds: bytes as decimal, comma separated. Empty
   when the parameter is absent; nullopt when it is malformed. */
std::optional<std::vector<uint8_t>> config_api_parse_value(const std::string &text);

} // namespace deskhop
