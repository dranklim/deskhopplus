/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
/* Flash, backed by a file: erase sets 0xff, program can only clear bits, the
   same two rules the real part follows. */
#include <stddef.h>
#include <stdint.h>

#define FLASH_PAGE_SIZE 256
#define FLASH_SECTOR_SIZE 4096
#define XIP_BASE 0x10000000u

void flash_range_erase(uint32_t flash_offs, size_t count);
void flash_range_program(uint32_t flash_offs, const uint8_t *data, size_t count);
