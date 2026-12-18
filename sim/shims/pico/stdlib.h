/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
#include <stdbool.h>
#include <stdint.h>
#include "pico/time.h"

#define GPIO_FUNC_UART 2
#define GPIO_IN 0
#define GPIO_OUT 1
#define PICO_DEFAULT_LED_PIN 25
int dh_debug_printf(const char *format, ...);
bool set_sys_clock_khz(uint32_t freq_khz, bool required);
void check_sys_clock_khz(uint32_t freq_khz, bool *out_ok, bool *out_uses_pll);
#define GPIO_FUNC_SPI 1
typedef unsigned int uint;

void gpio_init(uint gpio);
void gpio_set_dir(uint gpio, bool out);
void gpio_put(uint gpio, bool value);
bool gpio_get(uint gpio);
void gpio_set_function(uint gpio, int fn);
void gpio_pull_up(uint gpio);
void gpio_pull_down(uint gpio);
void gpio_disable_pulls(uint gpio);
