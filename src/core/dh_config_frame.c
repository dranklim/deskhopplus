/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include "dh_config_frame.h"

#include <string.h>

bool dh_cfg_get_encode(uint8_t id, uint8_t *out, size_t cap) {
    if (out == NULL || cap < DH_CFG_GET_BODY_SIZE)
        return false;
    out[0] = id;
    return true;
}

bool dh_cfg_get_decode(const uint8_t *body, size_t len, uint8_t *id) {
    if (body == NULL || id == NULL || len != DH_CFG_GET_BODY_SIZE)
        return false;
    *id = body[0];
    return true;
}

bool dh_cfg_set_encode(const dh_cfg_item *item, uint8_t *out, size_t cap) {
    if (item == NULL || out == NULL || cap < DH_CFG_SET_BODY_SIZE)
        return false;
    out[0] = item->id;
    memcpy(out + 1, item->value, DH_CFG_VALUE_SLOT);
    return true;
}

bool dh_cfg_set_decode(const uint8_t *body, size_t len, dh_cfg_item *item) {
    if (body == NULL || item == NULL || len != DH_CFG_SET_BODY_SIZE)
        return false;
    item->id = body[0];
    memcpy(item->value, body + 1, DH_CFG_VALUE_SLOT);
    return true;
}

bool dh_cfg_value_encode(uint8_t id, dh_cfg_status status, const uint8_t value[DH_CFG_VALUE_SLOT],
                         uint8_t *out, size_t cap) {
    if (out == NULL || cap < DH_CFG_VALUE_BODY_SIZE)
        return false;
    out[0] = id;
    out[1] = (uint8_t)status;
    memcpy(out + 2, value, DH_CFG_VALUE_SLOT);
    return true;
}

bool dh_cfg_value_decode(const uint8_t *body, size_t len, uint8_t *id, dh_cfg_status *status,
                         uint8_t value[DH_CFG_VALUE_SLOT]) {
    if (body == NULL || id == NULL || status == NULL || value == NULL ||
        len != DH_CFG_VALUE_BODY_SIZE)
        return false;
    *id = body[0];
    *status = (dh_cfg_status)body[1];
    memcpy(value, body + 2, DH_CFG_VALUE_SLOT);
    return true;
}

bool dh_cfg_ack_encode(uint8_t id, dh_cfg_status status, uint8_t *out, size_t cap) {
    if (out == NULL || cap < DH_CFG_SET_ACK_BODY_SIZE)
        return false;
    out[0] = id;
    out[1] = (uint8_t)status;
    return true;
}

bool dh_cfg_ack_decode(const uint8_t *body, size_t len, uint8_t *id, dh_cfg_status *status) {
    if (body == NULL || id == NULL || status == NULL || len != DH_CFG_SET_ACK_BODY_SIZE)
        return false;
    *id = body[0];
    *status = (dh_cfg_status)body[1];
    return true;
}

bool dh_cfg_save_ack_encode(dh_cfg_status status, uint8_t *out, size_t cap) {
    if (out == NULL || cap < DH_CFG_SAVE_ACK_BODY_SIZE)
        return false;
    out[0] = (uint8_t)status;
    return true;
}

bool dh_cfg_save_ack_decode(const uint8_t *body, size_t len, dh_cfg_status *status) {
    if (body == NULL || status == NULL || len != DH_CFG_SAVE_ACK_BODY_SIZE)
        return false;
    *status = (dh_cfg_status)body[0];
    return true;
}

bool dh_cfg_service_encode(uint8_t service, uint8_t *out, size_t cap) {
    if (out == NULL || cap < DH_CFG_SERVICE_BODY_SIZE)
        return false;
    out[0] = service;
    return true;
}

bool dh_cfg_service_decode(const uint8_t *body, size_t len, uint8_t *service) {
    if (body == NULL || service == NULL || len != DH_CFG_SERVICE_BODY_SIZE)
        return false;
    *service = body[0];
    return true;
}

bool dh_cfg_service_ack_encode(dh_cfg_status status, uint8_t *out, size_t cap) {
    if (out == NULL || cap < DH_CFG_SERVICE_ACK_BODY_SIZE)
        return false;
    out[0] = (uint8_t)status;
    return true;
}

bool dh_cfg_service_ack_decode(const uint8_t *body, size_t len, dh_cfg_status *status) {
    if (body == NULL || status == NULL || len != DH_CFG_SERVICE_ACK_BODY_SIZE)
        return false;
    *status = (dh_cfg_status)body[0];
    return true;
}

bool dh_cfg_trace_encode(uint8_t index, uint8_t half, uint8_t *out, size_t cap) {
    if (out == NULL || cap < DH_CFG_TRACE_BODY_SIZE)
        return false;
    out[0] = index;
    out[1] = half;
    return true;
}

bool dh_cfg_trace_decode(const uint8_t *body, size_t len, uint8_t *index, uint8_t *half) {
    if (body == NULL || index == NULL || half == NULL || len != DH_CFG_TRACE_BODY_SIZE)
        return false;
    *index = body[0];
    *half = body[1];
    return true;
}

bool dh_cfg_trace_ack_encode(const uint8_t answer[DH_CFG_TRACE_ACK_BODY_SIZE], uint8_t *out,
                             size_t cap) {
    if (answer == NULL || out == NULL || cap < DH_CFG_TRACE_ACK_BODY_SIZE)
        return false;
    memcpy(out, answer, DH_CFG_TRACE_ACK_BODY_SIZE);
    return true;
}

bool dh_cfg_trace_ack_decode(const uint8_t *body, size_t len,
                             uint8_t answer[DH_CFG_TRACE_ACK_BODY_SIZE]) {
    if (body == NULL || answer == NULL || len != DH_CFG_TRACE_ACK_BODY_SIZE)
        return false;
    memcpy(answer, body, DH_CFG_TRACE_ACK_BODY_SIZE);
    return true;
}

dh_cfg_status dh_cfg_read(uint8_t id, const dh_cfg_field *field, const uint8_t *base,
                          uint8_t value[DH_CFG_VALUE_SLOT]) {
    memset(value, 0, DH_CFG_VALUE_SLOT);
    if (field == NULL || base == NULL || field->id != id)
        return DH_CFG_ERR_UNKNOWN_FIELD;
    /* A field longer than the slot would be a map the slot cannot carry; the
       reply is the refusal rather than a value cut short. */
    if (field->len > DH_CFG_VALUE_SLOT)
        return DH_CFG_ERR_BAD_LENGTH;
    memcpy(value, base + field->offset, field->len);
    return DH_CFG_OK;
}

dh_cfg_status dh_cfg_write(const dh_cfg_item *item, const dh_cfg_field *field, uint8_t *base) {
    if (item == NULL || field == NULL || base == NULL || field->id != item->id)
        return DH_CFG_ERR_UNKNOWN_FIELD;
    if (field->readonly)
        return DH_CFG_ERR_READONLY;
    if (field->len > DH_CFG_VALUE_SLOT)
        return DH_CFG_ERR_BAD_LENGTH;
    /* The entry's own length, so a one-byte field next to another one does not
       take its neighbour's value with it. */
    memcpy(base + field->offset, item->value, field->len);
    return DH_CFG_OK;
}
