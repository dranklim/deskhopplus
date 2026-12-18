/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include "config_api.h"

#include <cstdlib>

namespace deskhop {

namespace {

/* "&id=207&value=4,0" → the value of one parameter, or nullopt. */
std::optional<std::string> query_parameter(const std::string &query, const std::string &name) {
    size_t at = 0;
    while (at < query.size()) {
        const size_t end = query.find('&', at);
        const std::string pair = query.substr(at, end == std::string::npos ? std::string::npos : end - at);
        const size_t equals = pair.find('=');
        if (equals != std::string::npos && pair.substr(0, equals) == name)
            return pair.substr(equals + 1);
        if (end == std::string::npos) break;
        at = end + 1;
    }
    return std::nullopt;
}

} // namespace

std::optional<std::vector<uint8_t>> config_api_parse_value(const std::string &text) {
    std::vector<uint8_t> value;
    if (text.empty()) return value;
    size_t at = 0;
    while (at <= text.size()) {
        const size_t end = text.find(',', at);
        const std::string field = text.substr(at, end == std::string::npos ? std::string::npos : end - at);
        if (field.empty()) return std::nullopt;
        for (const char c : field)
            if (c < '0' || c > '9') return std::nullopt;
        const unsigned long byte = std::strtoul(field.c_str(), nullptr, 10);
        if (byte > 255) return std::nullopt;
        value.push_back(static_cast<uint8_t>(byte));
        if (value.size() > DH_CFG_VALUE_SLOT) return std::nullopt;
        if (end == std::string::npos) break;
        at = end + 1;
    }
    return value;
}

ApiAction config_api_parse(const ApiRequest &request) {
    ApiAction action;
    const size_t question = request.target.find('?');
    const std::string path = request.target.substr(0, question);
    const std::string query = question == std::string::npos ? "" : request.target.substr(question + 1);

    if (request.method == "GET" && path == "/") {
        action.kind = ApiAction::Kind::Page;
        return action;
    }
    if (request.method == "GET" && path == "/api/state") {
        action.kind = ApiAction::Kind::State;
        return action;
    }
    if (request.method != "POST") {
        action.kind = ApiAction::Kind::NotFound;
        return action;
    }
    if (path == "/api/close") {
        action.kind = ApiAction::Kind::Close;
        return action;
    }
    if (path == "/api/save") {
        action.kind = ApiAction::Kind::Save;
        return action;
    }
    if (path == "/api/service") {
        const auto cmd_text = query_parameter(query, "cmd");
        if (!cmd_text || cmd_text->empty()) {
            action.kind = ApiAction::Kind::BadRequest;
            action.detail = "no service";
            return action;
        }
        for (const char c : *cmd_text)
            if (c < '0' || c > '9') {
                action.kind = ApiAction::Kind::BadRequest;
                action.detail = "the service is not a number";
                return action;
            }
        const unsigned long cmd = std::strtoul(cmd_text->c_str(), nullptr, 10);
        if (cmd == 0 || cmd > 255) {
            action.kind = ApiAction::Kind::BadRequest;
            action.detail = "the service does not fit in a byte";
            return action;
        }
        action.kind = ApiAction::Kind::Service;
        action.id = static_cast<uint8_t>(cmd);
        return action;
    }
    if (path == "/api/trace") {
        const auto index_text = query_parameter(query, "index");
        const auto half_text = query_parameter(query, "half");
        if (!index_text || index_text->empty() || !half_text || half_text->empty()) {
            action.kind = ApiAction::Kind::BadRequest;
            action.detail = "no trace record or half";
            return action;
        }
        for (const char c : *index_text)
            if (c < '0' || c > '9') {
                action.kind = ApiAction::Kind::BadRequest;
                action.detail = "the trace record is not a number";
                return action;
            }
        for (const char c : *half_text)
            if (c < '0' || c > '9') {
                action.kind = ApiAction::Kind::BadRequest;
                action.detail = "the trace half is not a number";
                return action;
            }
        const unsigned long index = std::strtoul(index_text->c_str(), nullptr, 10);
        const unsigned long half = std::strtoul(half_text->c_str(), nullptr, 10);
        if (index > 255 || half > 255) {
            action.kind = ApiAction::Kind::BadRequest;
            action.detail = "the trace record or half does not fit in a byte";
            return action;
        }
        action.kind = ApiAction::Kind::Trace;
        action.id = static_cast<uint8_t>(index);
        action.half = static_cast<uint8_t>(half);
        return action;
    }
    if (path != "/api/field") {
        action.kind = ApiAction::Kind::NotFound;
        return action;
    }

    const auto id_text = query_parameter(query, "id");
    if (!id_text || id_text->empty()) {
        action.kind = ApiAction::Kind::BadRequest;
        action.detail = "no field id";
        return action;
    }
    for (const char c : *id_text)
        if (c < '0' || c > '9') {
            action.kind = ApiAction::Kind::BadRequest;
            action.detail = "the field id is not a number";
            return action;
        }
    const unsigned long id = std::strtoul(id_text->c_str(), nullptr, 10);
    if (id > 255) {
        action.kind = ApiAction::Kind::BadRequest;
        action.detail = "the field id does not fit in a byte";
        return action;
    }
    action.id = static_cast<uint8_t>(id);

    const auto value_text = query_parameter(query, "value");
    if (!value_text) {
        action.kind = ApiAction::Kind::Read;
        return action;
    }
    const auto value = config_api_parse_value(*value_text);
    if (!value) {
        action.kind = ApiAction::Kind::BadRequest;
        action.detail = "the value is not bytes";
        return action;
    }
    action.kind = ApiAction::Kind::Write;
    action.value = *value;
    return action;
}

std::string config_api_answer(dh_cfg_status status, const std::vector<uint8_t> &value) {
    std::string answer = "{\"status\":" + std::to_string(static_cast<int>(status)) + ",\"value\":[";
    for (size_t i = 0; i < value.size(); ++i) {
        if (i) answer += ',';
        answer += std::to_string(static_cast<unsigned>(value[i]));
    }
    answer += "]}";
    return answer;
}

std::string config_api_state(bool connected) {
    return std::string("{\"connected\":") + (connected ? "1" : "0") + "}";
}

std::string config_api_refusal(const std::string &detail) {
    std::string safe;
    for (const char c : detail) safe += (c == '"' || c == '\\') ? '_' : c;
    return "{\"status\":4,\"detail\":\"" + safe + "\"}";
}

} // namespace deskhop
