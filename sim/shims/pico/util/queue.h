/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
/* The Pico SDK queue, replaced with a plain ring buffer so the firmware's
   queues run unchanged on a host. */
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct {
    uint8_t *buffer;
    size_t element_size;
    size_t element_count;
    size_t head, tail, level;
} queue_t;

void queue_init(queue_t *q, unsigned int element_size, unsigned int element_count);
void queue_free(queue_t *q);
bool queue_try_add(queue_t *q, const void *data);
bool queue_try_remove(queue_t *q, void *data);
bool queue_try_peek(queue_t *q, void *data);
bool queue_is_empty(queue_t *q);
bool queue_is_full(queue_t *q);
unsigned int queue_get_level(queue_t *q);
