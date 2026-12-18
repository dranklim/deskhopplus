/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
#include <stdint.h>
typedef struct { volatile uint32_t scratch[8]; } watchdog_hw_t;
extern watchdog_hw_t sim_watchdog_hw;
#define watchdog_hw (&sim_watchdog_hw)
#define PPB_BASE 0xE0000000u

void watchdog_update(void);
void watchdog_enable(uint32_t delay_ms, bool pause_on_debug);
bool watchdog_caused_reboot(void);
