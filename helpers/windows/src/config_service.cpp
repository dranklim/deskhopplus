/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include "config_service.h"

#include <cstring>

namespace deskhop {

ConfigService::ConfigService(Send send, std::function<void(const std::string &)> log, Done done)
    : send_(std::move(send)), log_(std::move(log)), done_(std::move(done)) {}

void ConfigService::finish(const Answer &answer) {
    const uint32_t cookie = cookie_;
    in_flight_ = false;
    cookie_ = 0;
    if (done_) done_(cookie, answer);
}

void ConfigService::send_failure(uint32_t cookie, const std::string &why) {
    log_("config request refused: " + why);
    Answer answer;
    answer.ok = false;
    answer.status = DH_CFG_ERR_REFUSED;
    if (done_) done_(cookie, answer);
}

uint32_t ConfigService::read(uint8_t id, uint32_t now_ms) {
    if (in_flight_) return 0;
    std::vector<uint8_t> body(DH_CFG_GET_BODY_SIZE, 0);
    if (!dh_cfg_get_encode(id, body.data(), body.size()) || !send_(DH_MSG_CFG_GET, body)) {
        log_("config read could not be sent: field " + std::to_string(id));
        return 0;
    }
    cookie_ = next_cookie_++;
    if (next_cookie_ == 0) next_cookie_ = 1; /* 0 means "no request" */
    in_flight_ = true;
    verb_ = Verb::Read;
    id_ = id;
    deadline_ = now_ms + kAnswerWindowMs;
    return cookie_;
}

uint32_t ConfigService::write(uint8_t id, const uint8_t *value, size_t len, uint32_t now_ms) {
    if (in_flight_) return 0;
    if (len > DH_CFG_VALUE_SLOT) return 0;
    dh_cfg_item item{};
    item.id = id;
    if (len > 0 && value != nullptr) std::memcpy(item.value, value, len);
    std::vector<uint8_t> body(DH_CFG_SET_BODY_SIZE, 0);
    if (!dh_cfg_set_encode(&item, body.data(), body.size()) || !send_(DH_MSG_CFG_SET, body)) {
        log_("config write could not be sent: field " + std::to_string(id));
        return 0;
    }
    cookie_ = next_cookie_++;
    if (next_cookie_ == 0) next_cookie_ = 1;
    in_flight_ = true;
    verb_ = Verb::Write;
    id_ = id;
    deadline_ = now_ms + kAnswerWindowMs;
    return cookie_;
}

uint32_t ConfigService::save(uint32_t now_ms) {
    if (in_flight_) return 0;
    if (!send_(DH_MSG_CFG_SAVE, {})) {
        log_("config save could not be sent");
        return 0;
    }
    cookie_ = next_cookie_++;
    if (next_cookie_ == 0) next_cookie_ = 1;
    in_flight_ = true;
    verb_ = Verb::Save;
    id_ = 0;
    deadline_ = now_ms + kAnswerWindowMs;
    return cookie_;
}

uint32_t ConfigService::service(uint8_t service, uint32_t now_ms) {
    if (in_flight_) return 0;
    std::vector<uint8_t> body(DH_CFG_SERVICE_BODY_SIZE, 0);
    if (!dh_cfg_service_encode(service, body.data(), body.size()) ||
        !send_(DH_MSG_CFG_SERVICE, body)) {
        log_("config service could not be sent: " + std::to_string(service));
        return 0;
    }
    cookie_ = next_cookie_++;
    if (next_cookie_ == 0) next_cookie_ = 1;
    in_flight_ = true;
    verb_ = Verb::Service;
    id_ = 0;
    deadline_ = now_ms + kAnswerWindowMs;
    return cookie_;
}

uint32_t ConfigService::trace(uint8_t index, uint8_t half, uint32_t now_ms) {
    if (in_flight_) return 0;
    std::vector<uint8_t> body(DH_CFG_TRACE_BODY_SIZE, 0);
    if (!dh_cfg_trace_encode(index, half, body.data(), body.size()) ||
        !send_(DH_MSG_CFG_TRACE, body)) {
        log_("config trace could not be sent: record " + std::to_string(index));
        return 0;
    }
    cookie_ = next_cookie_++;
    if (next_cookie_ == 0) next_cookie_ = 1;
    in_flight_ = true;
    verb_ = Verb::Trace;
    id_ = index;
    deadline_ = now_ms + kAnswerWindowMs;
    return cookie_;
}

/* The three image verbs are one shape: build the body, send it, arm the answer
   window. `kind` is what the board echoes back, and what a stale answer is told
   apart by. */
uint32_t ConfigService::image_begin(uint32_t total, uint32_t now_ms) {
    if (in_flight_) return 0;
    std::vector<uint8_t> body(DH_CFG_IMAGE_BEGIN_BODY_SIZE, 0);
    if (!dh_cfg_image_begin_encode(total, body.data(), body.size()) ||
        !send_(DH_MSG_CFG_IMAGE, body)) {
        log_("firmware image begin could not be sent");
        return 0;
    }
    cookie_ = next_cookie_++;
    if (next_cookie_ == 0) next_cookie_ = 1;
    in_flight_ = true;
    verb_ = Verb::Image;
    kind_ = DH_CFG_IMAGE_KIND_BEGIN;
    id_ = 0;
    deadline_ = now_ms + kAnswerWindowMs;
    return cookie_;
}

uint32_t ConfigService::image_data(uint32_t offset, const uint8_t *data, size_t len,
                                   uint32_t now_ms) {
    if (in_flight_) return 0;
    if (data == nullptr || len == 0 || (len % DH_CFG_IMAGE_PAGE) != 0) return 0;
    /* A frame the core would refuse to build is refused here, where there is a
       sentence to log, rather than at the send with nothing to say. */
    if (DH_CFG_IMAGE_DATA_HEAD_SIZE + len > DH_FRAME_MAX_PAYLOAD) {
        log_("firmware image page does not fit one frame: " + std::to_string(len) + " bytes");
        return 0;
    }
    std::vector<uint8_t> body(DH_CFG_IMAGE_DATA_HEAD_SIZE + len, 0);
    if (!dh_cfg_image_data_encode(offset, data, (uint32_t)len, body.data(), body.size()) ||
        !send_(DH_MSG_CFG_IMAGE, body)) {
        log_("firmware image page could not be sent: offset " + std::to_string(offset));
        return 0;
    }
    cookie_ = next_cookie_++;
    if (next_cookie_ == 0) next_cookie_ = 1;
    in_flight_ = true;
    verb_ = Verb::Image;
    kind_ = DH_CFG_IMAGE_KIND_DATA;
    id_ = 0;
    deadline_ = now_ms + kAnswerWindowMs;
    return cookie_;
}

uint32_t ConfigService::image_finish(uint32_t now_ms) {
    if (in_flight_) return 0;
    std::vector<uint8_t> body(DH_CFG_IMAGE_KIND_BODY_SIZE, 0);
    if (!dh_cfg_image_kind_encode(DH_CFG_IMAGE_KIND_FINISH, body.data(), body.size()) ||
        !send_(DH_MSG_CFG_IMAGE, body)) {
        log_("firmware image finish could not be sent");
        return 0;
    }
    cookie_ = next_cookie_++;
    if (next_cookie_ == 0) next_cookie_ = 1;
    in_flight_ = true;
    verb_ = Verb::Image;
    kind_ = DH_CFG_IMAGE_KIND_FINISH;
    id_ = 0;
    deadline_ = now_ms + kAnswerWindowMs;
    return cookie_;
}

uint32_t ConfigService::image_offset_of(const Answer &answer) {
    /* value[0] is the kind, 1..4 the offset, 5 the status — the ACK's bytes, kept
       as they arrived so a caller can read where the board stands. */
    return (uint32_t)answer.value[1] | ((uint32_t)answer.value[2] << 8) |
           ((uint32_t)answer.value[3] << 16) | ((uint32_t)answer.value[4] << 24);
}

uint8_t ConfigService::image_kind_of(const Answer &answer) { return answer.value[0]; }

bool ConfigService::received(uint8_t type, const uint8_t *body, size_t len, uint32_t now_ms) {
    (void)now_ms;
    if (type == DH_MSG_CFG_IMAGE_ACK) {
        uint8_t kind = 0;
        uint32_t offset = 0;
        dh_cfg_status status = DH_CFG_ERR_REFUSED;
        if (!dh_cfg_image_ack_decode(body, len, &kind, &offset, &status)) return true;
        /* No correlation id on these frames either: the kind is what says the
           answer belongs to the request in flight. An ACK for a page that
           already timed out must not be read as the answer to the next one — it
           would put the board's offset into a frame that has not been sent. */
        if (!in_flight_ || verb_ != Verb::Image || kind != kind_) {
            log_("stale firmware image ack for kind " + std::to_string(kind) + " ignored");
            return true;
        }
        Answer answer;
        answer.ok = status == DH_CFG_OK;
        answer.status = status;
        answer.value[0] = kind;
        answer.value[1] = (uint8_t)(offset & 0xff);
        answer.value[2] = (uint8_t)((offset >> 8) & 0xff);
        answer.value[3] = (uint8_t)((offset >> 16) & 0xff);
        answer.value[4] = (uint8_t)((offset >> 24) & 0xff);
        answer.value[5] = (uint8_t)status;
        finish(answer);
        return true;
    }
    if (type == DH_MSG_CFG_VALUE) {
        uint8_t id = 0;
        dh_cfg_status status = DH_CFG_ERR_REFUSED;
        std::array<uint8_t, DH_CFG_VALUE_SLOT> value{};
        if (!dh_cfg_value_decode(body, len, &id, &status, value.data())) return true;
        if (!in_flight_ || verb_ != Verb::Read || id != id_) {
            log_("stale config value for field " + std::to_string(id) + " ignored");
            return true;
        }
        Answer answer;
        answer.ok = status == DH_CFG_OK;
        answer.status = status;
        answer.value = value;
        finish(answer);
        return true;
    }
    if (type == DH_MSG_CFG_SET_ACK) {
        uint8_t id = 0;
        dh_cfg_status status = DH_CFG_ERR_REFUSED;
        if (!dh_cfg_ack_decode(body, len, &id, &status)) return true;
        if (!in_flight_ || verb_ != Verb::Write || id != id_) {
            log_("stale config write ack for field " + std::to_string(id) + " ignored");
            return true;
        }
        Answer answer;
        answer.ok = status == DH_CFG_OK;
        answer.status = status;
        finish(answer);
        return true;
    }
    if (type == DH_MSG_CFG_TRACE_ACK) {
        std::array<uint8_t, DH_CFG_TRACE_ACK_BODY_SIZE> answer{};
        if (!dh_cfg_trace_ack_decode(body, len, answer.data())) return true;
        /* The index the board answered for is the one this asked about: the
           frames carry no correlation id, so a mismatched index is a late
           answer to a request that already timed out. */
        if (!in_flight_ || verb_ != Verb::Trace || answer[0] != id_) {
            log_("stale config trace answer ignored");
            return true;
        }
        Answer done;
        done.ok = true;
        done.status = DH_CFG_OK;
        std::copy(answer.begin(), answer.end(), done.value.begin());
        finish(done);
        return true;
    }
    if (type == DH_MSG_CFG_SERVICE_ACK) {
        dh_cfg_status status = DH_CFG_ERR_REFUSED;
        if (!dh_cfg_service_ack_decode(body, len, &status)) return true;
        if (!in_flight_ || verb_ != Verb::Service) {
            log_("stale config service ack ignored");
            return true;
        }
        Answer answer;
        answer.ok = status == DH_CFG_OK;
        answer.status = status;
        finish(answer);
        return true;
    }
    if (type == DH_MSG_CFG_SAVE_ACK) {
        dh_cfg_status status = DH_CFG_ERR_REFUSED;
        if (!dh_cfg_save_ack_decode(body, len, &status)) return true;
        if (!in_flight_ || verb_ != Verb::Save) {
            log_("stale config save ack ignored");
            return true;
        }
        Answer answer;
        answer.ok = status == DH_CFG_OK;
        answer.status = status;
        finish(answer);
        return true;
    }
    return false;
}

void ConfigService::tick(uint32_t now_ms) {
    if (!in_flight_) return;
    if (static_cast<int32_t>(now_ms - deadline_) < 0) return;
    log_("config request timed out: field " + std::to_string(id_));
    Answer answer;
    answer.ok = false;
    answer.status = DH_CFG_ERR_REFUSED;
    finish(answer);
}

void ConfigService::session_ended() {
    if (!in_flight_) return;
    log_("config request dropped: the session ended");
    Answer answer;
    answer.ok = false;
    answer.status = DH_CFG_ERR_REFUSED;
    finish(answer);
}

} // namespace deskhop
