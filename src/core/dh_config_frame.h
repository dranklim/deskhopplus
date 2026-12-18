/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * Config over the helper channel: one field per frame.
 *
 * The config page has always reached the field map over the vendor HID slot,
 * which the board refuses outside config mode (queue_cfg_packet) — so changing
 * one setting meant the chord, a reboot, a mounted drive and a browser. These
 * six frames carry the same two verbs (read a field, write a field) plus the
 * commit over the authenticated helper session instead, so a helper can serve
 * the same page with nothing to reboot and nothing to mount.
 *
 * The field map's ids are the page's own (src/protocol.c api_field_map): one
 * byte, 0-224, and a value slot that holds every entry there — the longest is
 * seven bytes (a keymap chunk, the screensaver timers). The slot is eight so a
 * reader can memcpy it into a u64 without asking how long it really was; the
 * board writes the entry's own length and sends the rest as zeros.
 *
 * Every reply carries a status, including the read: a field this firmware does
 * not know must not be answered with the zeroes a reader would take for a
 * setting that really is zero.
 *
 * Pure C11: no I/O, no SDK. tests/config_frame_test.c is the gate.
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define DH_CFG_VALUE_SLOT 8u
#define DH_CFG_GET_BODY_SIZE 1u
#define DH_CFG_SET_BODY_SIZE (1u + DH_CFG_VALUE_SLOT)
#define DH_CFG_VALUE_BODY_SIZE (2u + DH_CFG_VALUE_SLOT)
#define DH_CFG_SET_ACK_BODY_SIZE 2u
#define DH_CFG_SAVE_ACK_BODY_SIZE 1u
#define DH_CFG_SERVICE_BODY_SIZE 1u
#define DH_CFG_SERVICE_ACK_BODY_SIZE 1u
#define DH_CFG_TRACE_BODY_SIZE 2u
#define DH_CFG_TRACE_ACK_BODY_SIZE 8u
/* The firmware image pushed over the session (0x1C / 0x1D). One kind byte, a
   byte offset and, for data, whole flash pages behind them. */
#define DH_CFG_IMAGE_BEGIN_BODY_SIZE 5u  /* kind:u8 total:u32 */
#define DH_CFG_IMAGE_DATA_HEAD_SIZE 7u   /* kind:u8 offset:u32 len:u16 then the bytes */
#define DH_CFG_IMAGE_KIND_BODY_SIZE 1u   /* kind:u8 (finish) */
#define DH_CFG_IMAGE_ACK_BODY_SIZE 6u    /* kind:u8 offset:u32 status:u8 */
/* The program granule of the board's flash: an image arrives a whole page at a
   time, so a frame that carries half of one is refused rather than buffered. */
#define DH_CFG_IMAGE_PAGE 256u

/*
 * What a reply says besides its value. Zero is success and is the only value a
 * writer may read as "the field now holds what you sent"; a refusal names its
 * reason so a page can tell a field its firmware does not know from one it may
 * not write.
 */
typedef enum {
    DH_CFG_OK = 0,
    DH_CFG_ERR_UNKNOWN_FIELD = 1,
    DH_CFG_ERR_READONLY = 2,
    DH_CFG_ERR_BAD_LENGTH = 3,
    DH_CFG_ERR_REFUSED = 4, /* this board will not store the config now */
    /* The image frames (0x1C) name their own refusals: an offset that is not
       where the image being received has reached, an image that did not add up
       to the one in flash, a kind this firmware does not know, and a push for a
       board that is busy receiving an image from somewhere else. */
    DH_CFG_ERR_OUT_OF_ORDER = 5,  /* not the offset this image is at */
    DH_CFG_ERR_CHECKSUM = 6,      /* what arrived is not what is in flash */
    DH_CFG_ERR_UNKNOWN_KIND = 7,  /* no such image kind */
    DH_CFG_ERR_BUSY = 8,          /* another transport is writing the image */
    DH_CFG_ERR_NOT_PUSHING = 9,   /* no image is coming from this helper */
} dh_cfg_status;

/* CFG_GET on its way in, and CFG_SET: the id, and for a write the value. */
typedef struct {
    uint8_t id;
    uint8_t value[DH_CFG_VALUE_SLOT];
} dh_cfg_item;

/*
 * One entry of the board's field map, as much of it as these rules need. The
 * board fills this from field_map_t; nothing here knows where a field lives.
 */
typedef struct {
    uint8_t id;
    bool readonly;
    uint8_t len; /* of the field in the block; at most DH_CFG_VALUE_SLOT */
    uint32_t offset;
} dh_cfg_field;

/* CFG_GET (h->d): the id of the field wanted. */
bool dh_cfg_get_encode(uint8_t id, uint8_t *out, size_t cap);
bool dh_cfg_get_decode(const uint8_t *body, size_t len, uint8_t *id);

/* CFG_SET (h->d): the id and the value the writer wants in it. */
bool dh_cfg_set_encode(const dh_cfg_item *item, uint8_t *out, size_t cap);
bool dh_cfg_set_decode(const uint8_t *body, size_t len, dh_cfg_item *item);

/* CFG_VALUE (d->h): the answer to a get, value zero-padded past the field. */
bool dh_cfg_value_encode(uint8_t id, dh_cfg_status status, const uint8_t value[DH_CFG_VALUE_SLOT],
                         uint8_t *out, size_t cap);
bool dh_cfg_value_decode(const uint8_t *body, size_t len, uint8_t *id, dh_cfg_status *status,
                         uint8_t value[DH_CFG_VALUE_SLOT]);

/* CFG_SET_ACK (d->h): the id it answers and what became of it. */
bool dh_cfg_ack_encode(uint8_t id, dh_cfg_status status, uint8_t *out, size_t cap);
bool dh_cfg_ack_decode(const uint8_t *body, size_t len, uint8_t *id, dh_cfg_status *status);

/* CFG_SAVE is empty on the way in; CFG_SAVE_ACK (d->h) carries the status. */
bool dh_cfg_save_ack_encode(dh_cfg_status status, uint8_t *out, size_t cap);
bool dh_cfg_save_ack_decode(const uint8_t *body, size_t len, dh_cfg_status *status);

/*
 * What a CFG_SERVICE frame asks the board to do: the four buttons the drive's
 * page sends as vendor packets, which the board only takes in config mode. One
 * byte in, one status out — the same status word the field frames use, so an
 * unknown service and a malformed body are told apart the way a bad field is.
 */
typedef enum {
    DH_CFG_SERVICE_BLINK = 1,      /* this board's LED */
    DH_CFG_SERVICE_BLINK_BOTH = 2, /* both boards' LEDs */
    DH_CFG_SERVICE_BOOTSEL = 3,    /* reboot into the bootloader */
    DH_CFG_SERVICE_WIPE = 4,       /* erase every setting and the helper pairing */
} dh_cfg_service;

/* CFG_SERVICE (h->d): which service. CFG_SERVICE_ACK (d->h): its status. */
bool dh_cfg_service_encode(uint8_t service, uint8_t *out, size_t cap);
bool dh_cfg_service_decode(const uint8_t *body, size_t len, uint8_t *service);
bool dh_cfg_service_ack_encode(dh_cfg_status status, uint8_t *out, size_t cap);
bool dh_cfg_service_ack_decode(const uint8_t *body, size_t len, dh_cfg_status *status);

/*
 * The cursor trace, which the drive's page reads through the vendor slot as one
 * six-byte half of a record at a time (index 0xff asks for the metadata: how
 * many records, the capacity, the record size). Eight bytes each way, and the
 * answer keeps the page's own shape byte for byte — index, then the count or
 * the half, then the six bytes — so a page needs no translation at all.
 */
bool dh_cfg_trace_encode(uint8_t index, uint8_t half, uint8_t *out, size_t cap);
bool dh_cfg_trace_decode(const uint8_t *body, size_t len, uint8_t *index, uint8_t *half);
bool dh_cfg_trace_ack_encode(const uint8_t answer[DH_CFG_TRACE_ACK_BODY_SIZE], uint8_t *out,
                             size_t cap);
bool dh_cfg_trace_ack_decode(const uint8_t *body, size_t len,
                             uint8_t answer[DH_CFG_TRACE_ACK_BODY_SIZE]);

/*
 * The firmware image, pushed by the helper (docs/protocol.md 0x1C / 0x1D).
 *
 * The board already has two ways to be given an image: the pull, where it asks
 * a newer peer board for it a word at a time over the inter-board link, and the
 * UF2 drop, where the host writes blocks onto the config-mode disk. Both cost
 * the user something — a peer already on the new image, or config mode and a
 * mounted drive. This is the third: the helper streams the image it was handed
 * over the session it already has, and the board writes it with the same page
 * writer and the same end-to-end CRC the other two use.
 *
 *   BEGIN   total:u32              the whole image, which must be 256 KB
 *   DATA    offset:u32 len:u16 b[] offset and len both whole pages
 *   FINISH  (nothing)              compare the CRC, then reboot — or say why not
 *
 * The answer repeats the kind and the offset the board now expects, so the
 * helper stays in step without a timeout of its own: the offset in an ACK is
 * the address of the next page it should send.
 */
typedef enum {
    DH_CFG_IMAGE_KIND_BEGIN = 1,
    DH_CFG_IMAGE_KIND_DATA = 2,
    DH_CFG_IMAGE_KIND_FINISH = 3,
} dh_cfg_image_kind;

bool dh_cfg_image_begin_encode(uint32_t total, uint8_t *out, size_t cap);
bool dh_cfg_image_begin_decode(const uint8_t *body, size_t len, uint32_t *total);
bool dh_cfg_image_data_encode(uint32_t offset, const uint8_t *data, uint32_t data_len,
                              uint8_t *out, size_t cap);
bool dh_cfg_image_data_decode(const uint8_t *body, size_t len, uint32_t *offset,
                              const uint8_t **data, uint32_t *data_len);
bool dh_cfg_image_kind_encode(uint8_t kind, uint8_t *out, size_t cap);
bool dh_cfg_image_kind_decode(const uint8_t *body, size_t len, uint8_t *kind);
bool dh_cfg_image_ack_encode(uint8_t kind, uint32_t offset, dh_cfg_status status, uint8_t *out,
                             size_t cap);
bool dh_cfg_image_ack_decode(const uint8_t *body, size_t len, uint8_t *kind, uint32_t *offset,
                             dh_cfg_status *status);

/*
 * The rules, over a plain block of memory the board hands in.
 *
 * `field` is NULL for an id the map does not have; the caller looks it up and
 * passes what it found, which keeps the map in the firmware and the refusals
 * here where a host test can reach them.
 */
dh_cfg_status dh_cfg_read(uint8_t id, const dh_cfg_field *field, const uint8_t *base,
                          uint8_t value[DH_CFG_VALUE_SLOT]);
dh_cfg_status dh_cfg_write(const dh_cfg_item *item, const dh_cfg_field *field, uint8_t *base);

#ifdef __cplusplus
} /* extern "C" */
#endif
