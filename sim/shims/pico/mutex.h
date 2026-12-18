/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
#include <stdbool.h>
#include <stdint.h>

struct mutex { int locked; };
typedef struct mutex mutex_t;

void mutex_init(mutex_t *m);
void mutex_enter_blocking(mutex_t *m);
bool mutex_try_enter(mutex_t *m, uint32_t *owner);
bool mutex_enter_timeout_ms(mutex_t *m, uint32_t ms);
void mutex_exit(mutex_t *m);
