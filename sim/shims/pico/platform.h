/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
/* What the linker script would do on the board: a variable that is not
   zeroed at startup. On a host it is just a variable. */
#define __uninitialized_ram(group) group
#define __time_critical_func(x) x
#define __not_in_flash(x) x
