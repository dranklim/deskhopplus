/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct {
    uint32_t ctrl;
    uint32_t transfer_count;
    uint32_t al2_write_addr_trig;
} dma_channel_hw_t;
typedef struct { dma_channel_hw_t ch[12]; } dma_hw_t;
extern dma_hw_t sim_dma_hw;
#define dma_hw (&sim_dma_hw)
#define DMA_SIZE_8 0
#define DMA_SIZE_16 1
#define DMA_SIZE_32 2
#define DREQ_UART1_RX 21
#define DREQ_FORCE 63
#define DREQ_UART0_TX 16
#define DREQ_UART0_RX 17
#define DREQ_UART1_TX 18
typedef struct { int channel; } dma_channel_config;

dma_channel_config dma_channel_get_default_config(unsigned int channel);
void channel_config_set_transfer_data_size(dma_channel_config *c, int size);
void channel_config_set_read_increment(dma_channel_config *c, bool incr);
void channel_config_set_write_increment(dma_channel_config *c, bool incr);
void channel_config_set_dreq(dma_channel_config *c, unsigned int dreq);
void channel_config_set_ring(dma_channel_config *c, bool write, unsigned int size_bits);
void channel_config_set_chain_to(dma_channel_config *c, unsigned int chain_to);
void dma_channel_configure(unsigned int channel, const dma_channel_config *config,
                           volatile void *write_addr, const volatile void *read_addr,
                           unsigned int transfer_count, bool trigger);
int dma_claim_unused_channel(bool required);
void dma_channel_start(unsigned int channel);
bool dma_channel_is_busy(unsigned int channel);
void dma_channel_transfer_from_buffer_now(unsigned int channel, const volatile void *read_addr,
                                          unsigned int transfer_count);
dma_channel_hw_t *dma_channel_hw_addr(unsigned int channel);
