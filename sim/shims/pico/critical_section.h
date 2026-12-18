/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
#include <stdint.h>

struct critical_section { int entered; };
typedef struct critical_section critical_section_t;

void critical_section_init(critical_section_t *cs);
void critical_section_init_with_lock_num(critical_section_t *cs, unsigned int lock_num);
void critical_section_deinit(critical_section_t *cs);
void critical_section_enter_blocking(critical_section_t *cs);
void critical_section_exit(critical_section_t *cs);
