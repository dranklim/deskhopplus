/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
#include <stdint.h>
typedef struct { int id; } uart_inst_t;
#define UART_PARITY_NONE 0
#define UART_PARITY_EVEN 1
#define UART_PARITY_ODD 2
#define UART_DATA_8_BITS 8
#define UART_STOP_BITS_1 1
typedef struct { volatile uint32_t dr; } uart_hw_t;
extern uart_hw_t sim_uart0_hw;
#define uart0_hw (&sim_uart0_hw)
extern uart_inst_t *uart0;
extern uart_inst_t *uart1;
uart_inst_t *uart_init(uart_inst_t *uart, uint32_t baudrate);
void uart_set_translate_crlf(uart_inst_t *uart, bool enabled);
void uart_set_hw_flow(uart_inst_t *uart, bool cts, bool rts);
void uart_set_format(uart_inst_t *uart, uint32_t data_bits, uint32_t stop_bits, int parity);
void uart_set_fifo_enabled(uart_inst_t *uart, bool enabled);
