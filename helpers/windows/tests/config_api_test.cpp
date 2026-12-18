/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The helper's local HTTP API, as text in and text out: which requests mean
 * what, what a malformed one is told, and the answer the page reads back.
 */

#include <cstdio>
#include <string>
#include <vector>

#include "config_api.h"

using deskhop::ApiAction;
using deskhop::ApiRequest;

static int failures = 0;

#define CHECK(cond, what)                                                    \
    do {                                                                     \
        if (!(cond)) {                                                       \
            ++failures;                                                      \
            std::printf("FAIL %s:%d %s\n", __FILE__, __LINE__, (what));      \
        }                                                                    \
    } while (0)

static ApiAction parse(const std::string &method, const std::string &target) {
    return deskhop::config_api_parse(ApiRequest{method, target, ""});
}

int main() {
    CHECK(parse("GET", "/").kind == ApiAction::Kind::Page, "GET / is not the page");
    CHECK(parse("POST", "/api/field?id=207").kind == ApiAction::Kind::Read, "a field request is not a read");
    CHECK(parse("POST", "/api/field?id=207").id == 207, "the read lost its field id");
    CHECK(parse("POST", "/api/field?id=17&value=5,0,0,0,0,0,0,0").kind == ApiAction::Kind::Write,
          "a value parameter is not a write");
    const ApiAction write = parse("POST", "/api/field?id=17&value=5,0,0,0,0,0,0,0");
    CHECK(write.id == 17 && write.value.size() == 8 && write.value[0] == 5,
          "the write lost its field or its value");
    CHECK(parse("POST", "/api/save").kind == ApiAction::Kind::Save, "a save is not a save");
    CHECK(parse("POST", "/api/service?cmd=1").kind == ApiAction::Kind::Service,
          "a service is not a service");
    CHECK(parse("POST", "/api/service?cmd=4").id == 4, "the service lost its command");
    const ApiAction trace = parse("POST", "/api/trace?index=255&half=1");
    CHECK(trace.kind == ApiAction::Kind::Trace, "a trace question is not a trace question");
    CHECK(trace.id == 255 && trace.half == 1, "the trace question lost its record or its half");
    CHECK(parse("GET", "/api/state").kind == ApiAction::Kind::State, "the state is not the state");
    /* The page's goodbye: the helper serves it only while it is being used, and
       this is what tells the helper the tab has closed. */
    CHECK(parse("POST", "/api/close").kind == ApiAction::Kind::Close,
          "the page's goodbye is not a goodbye");
    CHECK(deskhop::config_api_state(true) == "{\"connected\":1}", "the state is not what the page reads");
    CHECK(deskhop::config_api_state(false) == "{\"connected\":0}", "a missing board is not reported");

    /* Whatever is not one of those is refused, and a refusal names itself. */
    CHECK(parse("GET", "/api/field?id=1").kind == ApiAction::Kind::NotFound, "a GET to the API was answered");
    CHECK(parse("GET", "/api/close").kind == ApiAction::Kind::NotFound, "a GET to close was answered");
    CHECK(parse("POST", "/nonsense").kind == ApiAction::Kind::NotFound, "an unknown path was answered");
    CHECK(parse("POST", "/api/field").kind == ApiAction::Kind::BadRequest, "a field request with no id was answered");
    CHECK(parse("POST", "/api/service").kind == ApiAction::Kind::BadRequest, "a service with no command was answered");
    CHECK(parse("POST", "/api/service?cmd=x").kind == ApiAction::Kind::BadRequest,
          "a service command that is not a number was answered");
    CHECK(parse("POST", "/api/service?cmd=0").kind == ApiAction::Kind::BadRequest,
          "a service command of zero was answered");
    CHECK(parse("POST", "/api/service?cmd=300").kind == ApiAction::Kind::BadRequest,
          "a service command over 255 was answered");
    CHECK(parse("POST", "/api/trace?index=1").kind == ApiAction::Kind::BadRequest,
          "a trace question with no half was answered");
    CHECK(parse("POST", "/api/trace?half=1").kind == ApiAction::Kind::BadRequest,
          "a trace question with no record was answered");
    CHECK(parse("POST", "/api/trace?index=x&half=0").kind == ApiAction::Kind::BadRequest,
          "a trace record that is not a number was answered");
    CHECK(parse("POST", "/api/trace?index=1&half=x").kind == ApiAction::Kind::BadRequest,
          "a trace half that is not a number was answered");
    CHECK(parse("POST", "/api/trace?index=300&half=0").kind == ApiAction::Kind::BadRequest,
          "a trace record over 255 was answered");
    CHECK(parse("POST", "/api/field?id=x").kind == ApiAction::Kind::BadRequest, "a field id that is not a number was answered");
    CHECK(parse("POST", "/api/field?id=300").kind == ApiAction::Kind::BadRequest, "a field id over 255 was answered");
    CHECK(parse("POST", "/api/field?id=1&value=1,x").kind == ApiAction::Kind::BadRequest,
          "a value that is not bytes was answered");
    CHECK(parse("POST", "/api/field?id=1&value=256").kind == ApiAction::Kind::BadRequest,
          "a value byte over 255 was answered");
    CHECK(parse("POST", "/api/field?id=1&value=1,2,3,4,5,6,7,8,9").kind == ApiAction::Kind::BadRequest,
          "a value longer than the slot was answered");
    CHECK(parse("POST", "/api/field?id=1&value=").kind == ApiAction::Kind::Write,
          "an empty value is not a write of no bytes");
    CHECK(deskhop::config_api_parse(ApiRequest{"POST", "/api/field?id=1", ""}).detail.empty(),
          "an accepted request carries a refusal detail");

    /* The answer the page reads: the board's status and the value. */
    const std::string answer = deskhop::config_api_answer(DH_CFG_OK, {2, 5, 1});
    CHECK(answer == "{\"status\":0,\"value\":[2,5,1]}", "the answer is not what the page reads");
    CHECK(deskhop::config_api_answer(DH_CFG_ERR_READONLY, {}) == "{\"status\":2,\"value\":[]}",
          "a refusal was not answered with its status");
    CHECK(deskhop::config_api_refusal("bad \"thing\"").find('"') != std::string::npos,
          "the helper's own refusal is not JSON");

    if (failures) {
        std::printf("config_api_test: %d failure(s)\n", failures);
        return 1;
    }
    std::printf("config_api_test: ok\n");
    return 0;
}
