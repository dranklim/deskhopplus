/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
/* Pico-PIO-USB on a host: the root port is just a struct the harness sets. */
#include <stdbool.h>
#include <stdint.h>
#include "hardware/structs/usb.h"

#define PIO_USB_DP_PIN_DEFAULT 14
#define PIO_USB_DP_PIN 14

typedef struct {
    uint8_t pin_dp;
    uint8_t pin_dm;
    int tuh_max_ep;
} pio_usb_configuration_t;

#define PIO_USB_DEFAULT_CONFIG { .pin_dp = 14, .pin_dm = 15, .tuh_max_ep = 1 }

typedef struct {
    volatile bool connected;
    volatile bool suspended;
    uint8_t speed;
} root_port_t;

extern root_port_t sim_root_port;
#define PIO_USB_ROOT_PORT(n) (&sim_root_port)

void pio_usb_host_port_reset_start(uint8_t port_id);
void pio_usb_host_port_reset_end(uint8_t port_id);
