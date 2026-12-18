/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
#include <stdint.h>
#define USB_SOF_RD_BITS 0x7ffu
typedef struct { volatile uint32_t sof_rd; } usb_hw_t;
extern usb_hw_t sim_usb_hw;
#define usb_hw (&sim_usb_hw)
