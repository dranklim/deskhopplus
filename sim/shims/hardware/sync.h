/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
#include <stdint.h>
#define __dmb() ((void)0)
#define __compiler_memory_barrier() ((void)0)
#define __isb() ((void)0)

uint32_t save_and_disable_interrupts(void);
void restore_interrupts(uint32_t status);
