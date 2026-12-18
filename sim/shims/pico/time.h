/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
/* Host stand-in for the Pico SDK clock: a clock the harness moves by hand. */
#include <stdint.h>
#include "pico/platform.h"

typedef uint64_t absolute_time_t;

uint64_t time_us_64(void);
uint32_t time_us_32(void);
absolute_time_t get_absolute_time(void);
uint32_t to_ms_since_boot(absolute_time_t t);
uint64_t to_us_since_boot(absolute_time_t t);
int64_t absolute_time_diff_us(absolute_time_t from, absolute_time_t to);
void sleep_ms(uint32_t ms);
void sleep_us(uint64_t us);
void busy_wait_ms(uint32_t ms);
void busy_wait_us(uint64_t us);
