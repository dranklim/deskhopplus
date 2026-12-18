/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
void multicore_launch_core1(void (*entry)(void));
void multicore_reset_core1(void);
