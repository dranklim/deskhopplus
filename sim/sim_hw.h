/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * Running the firmware on a host: what the harness may do to the machine the
 * firmware thinks it is on.
 *
 * The RP2040 pieces DeskHop touches are stood in for in sim_hw.c: the flash is
 * a real 2 MB image mapped at the chip's own XIP_BASE, so `(uint32_t)ADDR_CONFIG
 * - XIP_BASE` is the same number it is on the board; the clock is one the
 * harness moves; the USB stacks are replaced by stubs that hand the harness
 * every report the firmware sends and let it say whether a host is attached.
 */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* The simulated flash: 2 MB at XIP_BASE, erased to 0xff. */
void sim_flash_init(void);
void sim_flash_load(const char *path);
void sim_flash_save(const char *path);
uint8_t *sim_flash(void);

/* A page of the image, for writing bytes the way an older firmware would. */
void sim_flash_put(uint32_t offset, const void *data, size_t length);

/* The clock: only the harness moves it, except that reading it costs a
   microsecond, which is what stops the firmware's spin-waits for ever. */
uint64_t sim_clock_us(void);
void sim_clock_advance_us(uint64_t us);

/* USB: is a host attached, and what did the firmware send it? */
void sim_usb_set_mounted(bool mounted);
void sim_usb_set_ready(bool ready);
void sim_usb_reset_reports(void);
unsigned int sim_usb_report_count(void);
bool sim_usb_report_get(unsigned int index, uint8_t *itf, uint8_t *report_id, uint8_t *data,
                        uint16_t *length);

/* What the firmware asked the board to do. */
bool sim_reboot_requested(void);
/* A pin that reads `level` whatever the firmware pulls it to: on board A the
   isolator holds BOARD_A_RX, which is how the firmware tells A from B. */
void sim_gpio_hold(uint8_t pin, bool level);
