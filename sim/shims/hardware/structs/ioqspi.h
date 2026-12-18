/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
#include <stdint.h>
enum gpio_override { GPIO_OVERRIDE_NORMAL = 0, GPIO_OVERRIDE_LOW = 1 };
#define IO_QSPI_GPIO_QSPI_SS_CTRL_OEOVER_LSB 8
#define IO_QSPI_GPIO_QSPI_SS_CTRL_OEOVER_BITS 0x300u
typedef struct { volatile uint32_t ctrl; } ioqspi_io_t;
typedef struct { ioqspi_io_t io[4]; } ioqspi_hw_t;
extern ioqspi_hw_t sim_ioqspi_hw;
#define ioqspi_hw (&sim_ioqspi_hw)
typedef struct { volatile uint32_t ctrl; } hw_reg32;

static inline void hw_write_masked(volatile uint32_t *addr, uint32_t values, uint32_t mask) {
    *addr = (*addr & ~mask) | (values & mask);
}
