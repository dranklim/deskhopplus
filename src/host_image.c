/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The image a helper pushes over its session (docs/protocol.md 0x1C / 0x1D).
 *
 * Runs inside channel_task, on the drain of the frame it arrived in — the same
 * place the field frames write the field map and CFG_SAVE writes flash, so the
 * rules about what may be written when are the ones already written down there
 * rather than a second copy of them.
 *
 * The page writer and the CRC are the pull's own: `write_flash_page` erases a
 * sector on the first page of it and programs 256 bytes, and the checksum is
 * accumulated over exactly the range `calculate_firmware_crc32` reads back, so a
 * byte lost between the host and the flash cannot pass for an image.
 */

#include "main.h"

#include "dh_config_frame.h"
#include "host_image.h"

/* Where everything the push needs lives: the running image, one program granule
   at a time, and the boundary the checksum stops at. */
#define HOST_IMAGE_SIZE STAGING_IMAGE_SIZE
#define HOST_IMAGE_CRC_RANGE (STAGING_IMAGE_SIZE - FLASH_SECTOR_SIZE)

/* Only a push of our own may be advanced, finished or restarted. A pull or a UF2
   drop has the same flag set and the same image under it, and two writers on one
   image is what #104 was. */
static bool host_image_ours(const device_t *state) {
    return state->fw.upgrade_in_progress && state->fw.source == FW_UPGRADE_SOURCE_HOST;
}

static void answer_of(host_image_answer *answer, uint8_t kind, uint32_t offset,
                      dh_cfg_status status) {
    answer->kind   = kind;
    answer->offset = offset;
    answer->status = status;
}

static void host_image_begin(device_t *state, const uint8_t *body, size_t length,
                             host_image_answer *answer) {
    uint32_t total = 0;
    if (!dh_cfg_image_begin_decode(body, length, &total)) {
        answer_of(answer, DH_CFG_IMAGE_KIND_BEGIN, state->fw.address, DH_CFG_ERR_BAD_LENGTH);
        return;
    }
    /* A transfer from the peer board or from the host's disk is writing the same
       pages; refusing is the whole of keeping them apart. A push of our own that
       starts again is a retry — the helper's after a checksum that did not add
       up — and restarting from zero is exactly what it means. */
    if (state->fw.upgrade_in_progress && state->fw.source != FW_UPGRADE_SOURCE_HOST) {
        answer_of(answer, DH_CFG_IMAGE_KIND_BEGIN, state->fw.address, DH_CFG_ERR_BUSY);
        return;
    }
    if (total != HOST_IMAGE_SIZE) {
        answer_of(answer, DH_CFG_IMAGE_KIND_BEGIN, state->fw.address, DH_CFG_ERR_BAD_LENGTH);
        return;
    }

    state->fw.upgrade_in_progress = true;
    state->fw.source              = FW_UPGRADE_SOURCE_HOST;
    state->fw.address             = 0;
    state->fw.checksum            = 0xffffffffu;
    /* image_dirty is deliberately left alone: a retry over an image already
       written is still a half-new image until the checksum says otherwise. */
    fw_upgrade_progress(&state->fw, time_us_32());
    answer_of(answer, DH_CFG_IMAGE_KIND_BEGIN, 0, DH_CFG_OK);
}

static void host_image_data(device_t *state, const uint8_t *body, size_t length,
                            host_image_answer *answer) {
    if (!host_image_ours(state)) {
        answer_of(answer, DH_CFG_IMAGE_KIND_DATA, state->fw.address, DH_CFG_ERR_NOT_PUSHING);
        return;
    }

    uint32_t offset = 0, data_len = 0;
    const uint8_t *data = NULL;
    if (!dh_cfg_image_data_decode(body, length, &offset, &data, &data_len) || data_len == 0 ||
        (data_len % DH_CFG_IMAGE_PAGE) != 0 || offset > HOST_IMAGE_SIZE ||
        data_len > HOST_IMAGE_SIZE - offset) {
        answer_of(answer, DH_CFG_IMAGE_KIND_DATA, state->fw.address, DH_CFG_ERR_BAD_LENGTH);
        return;
    }
    /* Sequential on purpose: the answer carries the offset the board is at, so a
       helper that fell behind or ran ahead is told where to carry on from rather
       than being allowed to scribble pages in any order. */
    if (offset != state->fw.address) {
        answer_of(answer, DH_CFG_IMAGE_KIND_DATA, state->fw.address, DH_CFG_ERR_OUT_OF_ORDER);
        return;
    }

    for (uint32_t at = 0; at < data_len; at += DH_CFG_IMAGE_PAGE) {
        const uint32_t here = offset + at;
        if (here < HOST_IMAGE_CRC_RANGE)
            for (uint32_t i = 0; i < DH_CFG_IMAGE_PAGE; i++)
                state->fw.checksum = crc32_iter(state->fw.checksum, data[at + i]);
        write_flash_page((uint32_t)ADDR_FW_RUNNING + here - XIP_BASE,
                         (uint8_t *)&data[at]);
        /* The running image is part-old and part-new from this page on. */
        state->fw.image_dirty = true;
    }

    state->fw.address = offset + data_len;
    fw_upgrade_progress(&state->fw, time_us_32());
    /* One blink per sector, the same visual the other two transports give. */
    if ((state->fw.address & (FLASH_SECTOR_SIZE - 1u)) == 0)
        toggle_led();
    watchdog_update();
    answer_of(answer, DH_CFG_IMAGE_KIND_DATA, state->fw.address, DH_CFG_OK);
}

static void host_image_finish(device_t *state, host_image_answer *answer) {
    if (!host_image_ours(state)) {
        answer_of(answer, DH_CFG_IMAGE_KIND_FINISH, state->fw.address, DH_CFG_ERR_NOT_PUSHING);
        return;
    }
    if (state->fw.address != HOST_IMAGE_SIZE) {
        answer_of(answer, DH_CFG_IMAGE_KIND_FINISH, state->fw.address, DH_CFG_ERR_OUT_OF_ORDER);
        return;
    }

    const uint32_t wanted = ~state->fw.checksum;
    if (wanted != calculate_firmware_crc32()) {
        /* What arrived is not what is in flash: the helper may send the image
           again from zero, and starting over is its call — a BEGIN does it. The
           board keeps the transfer open and the image dirty, so a helper that
           walks away instead costs the ROM recovery the stall rule asks for. */
        state->fw.address  = 0;
        state->fw.checksum = 0xffffffffu;
        answer_of(answer, DH_CFG_IMAGE_KIND_FINISH, 0, DH_CFG_ERR_CHECKSUM);
        return;
    }

    state->fw.image_dirty         = false;
    state->fw.upgrade_in_progress = false;
    state->fw.source              = FW_UPGRADE_SOURCE_NONE;
    state->fw.address             = 0;
    /* The session the push arrived on ends with the reboot; the answer is queued
       before this returns, so the helper may see the reconnect before the ACK. */
    state->reboot_requested = true;
    answer_of(answer, DH_CFG_IMAGE_KIND_FINISH, HOST_IMAGE_SIZE, DH_CFG_OK);
}

void host_image_frame(device_t *state, const uint8_t *body, size_t length,
                      host_image_answer *answer) {
    answer_of(answer, 0, state->fw.address, DH_CFG_ERR_BAD_LENGTH);
    if (state == NULL || answer == NULL || body == NULL || length < 1)
        return;

    switch (body[0]) {
    case DH_CFG_IMAGE_KIND_BEGIN:
        host_image_begin(state, body, length, answer);
        break;
    case DH_CFG_IMAGE_KIND_DATA:
        host_image_data(state, body, length, answer);
        break;
    case DH_CFG_IMAGE_KIND_FINISH: {
        uint8_t kind = 0;
        if (!dh_cfg_image_kind_decode(body, length, &kind)) {
            answer_of(answer, DH_CFG_IMAGE_KIND_FINISH, state->fw.address, DH_CFG_ERR_BAD_LENGTH);
            break;
        }
        host_image_finish(state, answer);
        break;
    }
    default:
        /* Not a kind this firmware knows — named as such rather than read as a
           malformed frame, because a newer helper's frame is not a broken one. */
        answer_of(answer, body[0], state->fw.address, DH_CFG_ERR_UNKNOWN_KIND);
        break;
    }
}
