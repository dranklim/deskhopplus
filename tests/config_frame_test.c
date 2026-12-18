/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The config frames and the rules over a field: the wire layout, and what a
 * read or a write answers for a field that is unknown, read-only or in the
 * block one byte long.
 *
 * tests/channel_lifecycle_test.c carries the other half (an authenticated
 * frame reaches the board's handler; an unauthenticated one does not).
 */
#include <stdio.h>
#include <string.h>

#include "dh_config_frame.h"

static int failures;
#define CHECK(condition, message) do { \
    if (!(condition)) { fprintf(stderr, "FAIL config_frame: %s\n", message); failures++; } \
} while (0)

int main(void) {
    /* CFG_GET: one byte, the field's id. */
    uint8_t get_body[DH_CFG_GET_BODY_SIZE] = {0};
    CHECK(DH_CFG_GET_BODY_SIZE == 1, "CFG_GET is not one byte");
    CHECK(dh_cfg_get_encode(207, get_body, sizeof get_body), "CFG_GET did not encode");
    CHECK(get_body[0] == 207, "CFG_GET body changed");
    uint8_t id = 0;
    CHECK(dh_cfg_get_decode(get_body, sizeof get_body, &id) && id == 207,
          "CFG_GET did not round-trip");
    CHECK(!dh_cfg_get_decode(get_body, 0, &id), "empty CFG_GET was accepted");
    CHECK(!dh_cfg_get_decode(NULL, 1, &id), "NULL CFG_GET was accepted");

    /* CFG_SET: the id and an eight-byte slot, whatever the field's length. */
    dh_cfg_item item = {0};
    item.id = 17;
    item.value[0] = 5; /* a one-byte field: border_direction is byte 17 */
    uint8_t set_body[DH_CFG_SET_BODY_SIZE] = {0};
    CHECK(DH_CFG_SET_BODY_SIZE == 9, "CFG_SET is not nine bytes");
    CHECK(dh_cfg_set_encode(&item, set_body, sizeof set_body), "CFG_SET did not encode");
    CHECK(set_body[0] == 17 && set_body[1] == 5 && set_body[8] == 0, "CFG_SET wire body changed");
    dh_cfg_item decoded = {0};
    CHECK(dh_cfg_set_decode(set_body, sizeof set_body, &decoded), "CFG_SET did not round-trip");
    CHECK(decoded.id == 17 && decoded.value[0] == 5 && decoded.value[7] == 0,
          "CFG_SET did not round-trip its value");
    CHECK(!dh_cfg_set_decode(set_body, sizeof set_body - 1, &decoded), "short CFG_SET was accepted");

    /* CFG_VALUE: id, status, the slot — a read that failed says so instead of
       answering zeroes a page would show as a setting. */
    const uint8_t value[DH_CFG_VALUE_SLOT] = {1, 2, 3, 4, 5, 0, 0, 0};
    uint8_t value_body[DH_CFG_VALUE_BODY_SIZE] = {0};
    CHECK(DH_CFG_VALUE_BODY_SIZE == 10, "CFG_VALUE is not ten bytes");
    CHECK(dh_cfg_value_encode(51, DH_CFG_OK, value, value_body, sizeof value_body),
          "CFG_VALUE did not encode");
    CHECK(value_body[0] == 51 && value_body[1] == DH_CFG_OK && value_body[2] == 1 &&
              value_body[6] == 5 && value_body[9] == 0,
          "CFG_VALUE wire body changed");
    uint8_t got_id = 0, got_value[DH_CFG_VALUE_SLOT] = {0};
    dh_cfg_status got_status = DH_CFG_OK;
    CHECK(dh_cfg_value_decode(value_body, sizeof value_body, &got_id, &got_status, got_value),
          "CFG_VALUE did not decode");
    CHECK(got_id == 51 && got_status == DH_CFG_OK && memcmp(got_value, value, sizeof value) == 0,
          "CFG_VALUE did not round-trip");
    CHECK(!dh_cfg_value_decode(value_body, sizeof value_body - 1, &got_id, &got_status, got_value),
          "short CFG_VALUE was accepted");

    /* CFG_SET_ACK and CFG_SAVE_ACK: the refusal a writer reads. */
    uint8_t ack_body[DH_CFG_SET_ACK_BODY_SIZE] = {0};
    CHECK(dh_cfg_ack_encode(17, DH_CFG_ERR_READONLY, ack_body, sizeof ack_body),
          "CFG_SET_ACK did not encode");
    CHECK(ack_body[0] == 17 && ack_body[1] == DH_CFG_ERR_READONLY, "CFG_SET_ACK body changed");
    CHECK(dh_cfg_ack_decode(ack_body, sizeof ack_body, &got_id, &got_status) &&
              got_id == 17 && got_status == DH_CFG_ERR_READONLY,
          "CFG_SET_ACK did not round-trip");
    CHECK(!dh_cfg_ack_decode(ack_body, 1, &got_id, &got_status), "short CFG_SET_ACK was accepted");
    uint8_t save_ack[DH_CFG_SAVE_ACK_BODY_SIZE] = {0};
    CHECK(dh_cfg_save_ack_encode(DH_CFG_ERR_REFUSED, save_ack, sizeof save_ack),
          "CFG_SAVE_ACK did not encode");
    CHECK(dh_cfg_save_ack_decode(save_ack, sizeof save_ack, &got_status) &&
              got_status == DH_CFG_ERR_REFUSED,
          "CFG_SAVE_ACK did not round-trip");
    CHECK(!dh_cfg_save_ack_decode(save_ack, 0, &got_status), "empty CFG_SAVE_ACK was accepted");

    /* CFG_SERVICE and its ack: one byte in, one status out. The service is not a
       field, so an id past the enum must not be read as a service the board
       knows — the decode says the bytes are a service and the board says which
       ones it takes. */
    uint8_t service_body[DH_CFG_SERVICE_BODY_SIZE] = {0};
    CHECK(dh_cfg_service_encode(DH_CFG_SERVICE_WIPE, service_body, sizeof service_body),
          "CFG_SERVICE did not encode");
    uint8_t got_service = 0;
    CHECK(dh_cfg_service_decode(service_body, sizeof service_body, &got_service) &&
              got_service == DH_CFG_SERVICE_WIPE,
          "CFG_SERVICE did not round-trip");
    CHECK(!dh_cfg_service_decode(service_body, 0, &got_service), "empty CFG_SERVICE was accepted");
    CHECK(!dh_cfg_service_decode(service_body, sizeof service_body + 1, &got_service),
          "an over-long CFG_SERVICE was accepted");
    uint8_t service_ack[DH_CFG_SERVICE_ACK_BODY_SIZE] = {0};
    CHECK(dh_cfg_service_ack_encode(DH_CFG_ERR_UNKNOWN_FIELD, service_ack, sizeof service_ack),
          "CFG_SERVICE_ACK did not encode");
    CHECK(dh_cfg_service_ack_decode(service_ack, sizeof service_ack, &got_status) &&
              got_status == DH_CFG_ERR_UNKNOWN_FIELD,
          "CFG_SERVICE_ACK did not round-trip");
    CHECK(!dh_cfg_service_ack_decode(service_ack, 0, &got_status), "empty CFG_SERVICE_ACK was accepted");

    /* CFG_TRACE: two bytes in (the record, which half), eight bytes back in the
       page's own shape. A body of any other length is not a trace question. */
    uint8_t trace_body[DH_CFG_TRACE_BODY_SIZE] = {0};
    CHECK(dh_cfg_trace_encode(0xff, 0, trace_body, sizeof trace_body), "CFG_TRACE did not encode");
    uint8_t got_index = 0, got_half = 0;
    CHECK(dh_cfg_trace_decode(trace_body, sizeof trace_body, &got_index, &got_half) &&
              got_index == 0xff && got_half == 0,
          "CFG_TRACE did not round-trip");
    CHECK(!dh_cfg_trace_decode(trace_body, 1, &got_index, &got_half), "short CFG_TRACE was accepted");
    const uint8_t trace_answer_in[DH_CFG_TRACE_ACK_BODY_SIZE] = {0xff, 3, 32, 12, 0, 0, 0, 0};
    uint8_t trace_answer[DH_CFG_TRACE_ACK_BODY_SIZE] = {0};
    CHECK(dh_cfg_trace_ack_encode(trace_answer_in, trace_answer, sizeof trace_answer),
          "CFG_TRACE_ACK did not encode");
    uint8_t trace_answer_out[DH_CFG_TRACE_ACK_BODY_SIZE] = {0};
    CHECK(dh_cfg_trace_ack_decode(trace_answer, sizeof trace_answer, trace_answer_out) &&
              memcmp(trace_answer_out, trace_answer_in, sizeof trace_answer_in) == 0,
          "CFG_TRACE_ACK did not round-trip");
    CHECK(!dh_cfg_trace_ack_decode(trace_answer, 4, trace_answer_out),
          "a cut-off CFG_TRACE_ACK was accepted");

    /* CFG_IMAGE: the kinds the helper pushes an image with, and the ack that
       says where the board's image stands. The data frame's own length field is
       checked against the bytes that came with it — a frame that does not say
       what it carries is not one to write a page from. */
    uint8_t begin_body[DH_CFG_IMAGE_BEGIN_BODY_SIZE] = {0};
    CHECK(dh_cfg_image_begin_encode(256u * 1024u, begin_body, sizeof begin_body),
          "CFG_IMAGE begin did not encode");
    uint32_t got_total = 0;
    CHECK(dh_cfg_image_begin_decode(begin_body, sizeof begin_body, &got_total) &&
              got_total == 256u * 1024u,
          "CFG_IMAGE begin did not round-trip");
    CHECK(!dh_cfg_image_begin_decode(begin_body, sizeof begin_body - 1, &got_total),
          "a cut-off CFG_IMAGE begin was accepted");

    uint8_t pages[DH_CFG_IMAGE_DATA_HEAD_SIZE + 2 * DH_CFG_IMAGE_PAGE];
    for (size_t i = 0; i < sizeof pages; i++)
        pages[i] = 0;
    uint8_t payload[2 * DH_CFG_IMAGE_PAGE];
    for (size_t i = 0; i < sizeof payload; i++)
        payload[i] = (uint8_t)(i * 3u);
    CHECK(dh_cfg_image_data_encode(4096, payload, sizeof payload, pages, sizeof pages),
          "CFG_IMAGE data did not encode");
    uint32_t got_offset = 0, got_len = 0;
    const uint8_t *got_data = NULL;
    CHECK(dh_cfg_image_data_decode(pages, sizeof pages, &got_offset, &got_data, &got_len) &&
              got_offset == 4096 && got_len == sizeof payload &&
              memcmp(got_data, payload, sizeof payload) == 0,
          "CFG_IMAGE data did not round-trip");
    CHECK(!dh_cfg_image_data_decode(pages, sizeof pages - 1, &got_offset, &got_data, &got_len),
          "a CFG_IMAGE data frame whose length field disagreed with its bytes was accepted");
    CHECK(!dh_cfg_image_data_decode(pages, DH_CFG_IMAGE_DATA_HEAD_SIZE - 1, &got_offset, &got_data,
                                    &got_len),
          "a CFG_IMAGE data frame with no head was accepted");

    uint8_t finish_body[DH_CFG_IMAGE_KIND_BODY_SIZE] = {0};
    CHECK(dh_cfg_image_kind_encode(DH_CFG_IMAGE_KIND_FINISH, finish_body, sizeof finish_body),
          "CFG_IMAGE finish did not encode");
    uint8_t got_kind = 0;
    CHECK(dh_cfg_image_kind_decode(finish_body, sizeof finish_body, &got_kind) &&
              got_kind == DH_CFG_IMAGE_KIND_FINISH,
          "CFG_IMAGE finish did not round-trip");

    uint8_t image_ack[DH_CFG_IMAGE_ACK_BODY_SIZE] = {0};
    CHECK(dh_cfg_image_ack_encode(DH_CFG_IMAGE_KIND_DATA, 262144, DH_CFG_ERR_CHECKSUM, image_ack,
                                  sizeof image_ack),
          "CFG_IMAGE_ACK did not encode");
    uint8_t got_ack_kind = 0;
    uint32_t got_ack_offset = 0;
    dh_cfg_status got_ack_status = DH_CFG_OK;
    CHECK(dh_cfg_image_ack_decode(image_ack, sizeof image_ack, &got_ack_kind, &got_ack_offset,
                                  &got_ack_status) &&
              got_ack_kind == DH_CFG_IMAGE_KIND_DATA && got_ack_offset == 262144 &&
              got_ack_status == DH_CFG_ERR_CHECKSUM,
          "CFG_IMAGE_ACK did not round-trip");
    CHECK(!dh_cfg_image_ack_decode(image_ack, 4, &got_ack_kind, &got_ack_offset, &got_ack_status),
          "a cut-off CFG_IMAGE_ACK was accepted");

    /* The rules over a block of memory, standing in for global_state. */
    uint8_t block[16];
    for (size_t i = 0; i < sizeof block; i++)
        block[i] = (uint8_t)(0xA0 + i);
    const dh_cfg_field writable = {.id = 17, .readonly = false, .len = 1, .offset = 3};
    const dh_cfg_field readonly_field = {.id = 0, .readonly = true, .len = 2, .offset = 8};
    const dh_cfg_field wide = {.id = 21, .readonly = false, .len = 7, .offset = 4};

    uint8_t read_back[DH_CFG_VALUE_SLOT] = {0};
    CHECK(dh_cfg_read(17, &writable, block, read_back) == DH_CFG_OK, "read refused a good field");
    CHECK(read_back[0] == 0xA3 && read_back[1] == 0 && read_back[7] == 0,
          "a one-byte read is not zero-padded past the field");
    CHECK(dh_cfg_read(21, &wide, block, read_back) == DH_CFG_OK, "read refused a seven-byte field");
    CHECK(read_back[0] == 0xA4 && read_back[6] == 0xAA && read_back[7] == 0,
          "a seven-byte read did not take its own length");

    /* An id the map does not have, and an id whose entry is for another id. */
    CHECK(dh_cfg_read(99, NULL, block, read_back) == DH_CFG_ERR_UNKNOWN_FIELD,
          "unknown field was not refused");
    CHECK(read_back[0] == 0 && read_back[7] == 0, "a refused read left a value behind");
    CHECK(dh_cfg_read(18, &writable, block, read_back) == DH_CFG_ERR_UNKNOWN_FIELD,
          "an entry for another id was used");

    /* A write takes the field's own length and leaves the neighbour alone. */
    dh_cfg_item set = {0};
    set.id = 17;
    set.value[0] = 0x5A;
    set.value[1] = 0xFF; /* past a one-byte field: must not reach offset 4 */
    CHECK(dh_cfg_write(&set, &writable, block) == DH_CFG_OK, "write refused a good field");
    CHECK(block[3] == 0x5A, "the write did not land");
    CHECK(block[4] == 0xA4, "a one-byte write spilled into the next field");
    CHECK(dh_cfg_write(&set, &readonly_field, block) == DH_CFG_ERR_UNKNOWN_FIELD,
          "a write to another id's entry was allowed");
    dh_cfg_item ro = set;
    ro.id = 0;
    CHECK(dh_cfg_write(&ro, &readonly_field, block) == DH_CFG_ERR_READONLY,
          "a read-only field was written");
    CHECK(block[8] == 0xA8 && block[9] == 0xA9, "a refused write changed the block");

    /* A field longer than the slot is a refusal on both verbs. */
    const dh_cfg_field too_wide = {.id = 30, .readonly = false, .len = 9, .offset = 0};
    dh_cfg_item wide_set = {0};
    wide_set.id = 30;
    CHECK(dh_cfg_read(30, &too_wide, block, read_back) == DH_CFG_ERR_BAD_LENGTH,
          "a field longer than the slot was read");
    CHECK(dh_cfg_write(&wide_set, &too_wide, block) == DH_CFG_ERR_BAD_LENGTH,
          "a field longer than the slot was written");

    if (failures == 0)
        printf("config_frame: all checks passed\n");
    return failures != 0;
}
