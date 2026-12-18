/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
#include <stdint.h>
typedef struct { volatile uint32_t gpio_hi_in; } sio_hw_t;
extern sio_hw_t sim_sio_hw;
#define sio_hw (&sim_sio_hw)
