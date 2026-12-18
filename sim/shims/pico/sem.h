/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
#include <stdbool.h>
#include <stdint.h>

struct semaphore { int permits; };
typedef struct semaphore sem_t;

void sem_init(sem_t *sem, int16_t initial_permits, int16_t max_permits);
void sem_reset(sem_t *sem, int16_t permits);
void sem_release(sem_t *sem);
void sem_acquire_blocking(sem_t *sem);
bool sem_acquire_timeout_ms(sem_t *sem, uint32_t ms);
bool sem_try_acquire(sem_t *sem);
int16_t sem_get_available(sem_t *sem);
