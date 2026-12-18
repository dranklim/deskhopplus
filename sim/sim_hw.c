/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The RP2040, as far as this firmware can tell.
 *
 * Nothing here is a model of the chip: it is the handful of registers and
 * calls DeskHop touches, with the two behaviours that matter kept honest —
 * flash (erase is 0xff, a program can only clear bits) and the clock.
 */

#define _GNU_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#include "sim_hw.h"

#include "pico/bootrom.h"
#include "pico/critical_section.h"
#include "pico/multicore.h"
#include "pico/mutex.h"
#include "pico/rand.h"
#include "pico/sem.h"
#include "pico/stdlib.h"
#include "pico/time.h"
#include "pico/unique_id.h"
#include "pico/util/queue.h"
#include "hardware/dma.h"
#include "hardware/flash.h"
#include "hardware/sync.h"
#include "hardware/uart.h"
#include "hardware/watchdog.h"
#include "hardware/structs/ioqspi.h"
#include "hardware/structs/sio.h"
#include "hardware/structs/usb.h"
#include "pio_usb.h"
#include "tusb.h"
#include "device/dcd.h"

/* ================================================== *
 * Flash, mapped where the chip puts it
 * ================================================== */

#define SIM_FLASH_SIZE (2048u * 1024u)

static uint8_t *flash_image;

void sim_flash_init(void) {
    if (flash_image)
        return;
    void *want = (void *)(uintptr_t)XIP_BASE;
    flash_image = mmap(want, SIM_FLASH_SIZE, PROT_READ | PROT_WRITE,
                       MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
    if (flash_image == MAP_FAILED || flash_image != want) {
        fprintf(stderr, "sim: could not map the flash at 0x%08x\n", (unsigned)XIP_BASE);
        exit(1);
    }
    memset(flash_image, 0xff, SIM_FLASH_SIZE);
}

uint8_t *sim_flash(void) {
    sim_flash_init();
    return flash_image;
}

void sim_flash_put(uint32_t offset, const void *data, size_t length) {
    uint8_t *image = sim_flash();
    if (offset + length > SIM_FLASH_SIZE) {
        fprintf(stderr, "sim: write past the end of the flash\n");
        exit(1);
    }
    memcpy(image + offset, data, length);
}

void sim_flash_load(const char *path) {
    uint8_t *image = sim_flash();
    FILE *file = fopen(path, "rb");
    if (!file)
        return;
    size_t got = fread(image, 1, SIM_FLASH_SIZE, file);
    fclose(file);
    fprintf(stderr, "sim: flash image %s, %zu bytes in\n", path, got);
}

void sim_flash_save(const char *path) {
    uint8_t *image = sim_flash();
    FILE *file = fopen(path, "wb");
    if (!file) {
        fprintf(stderr, "sim: cannot write %s\n", path);
        return;
    }
    fwrite(image, 1, SIM_FLASH_SIZE, file);
    fclose(file);
}

void flash_range_erase(uint32_t flash_offs, size_t count) {
    uint8_t *image = sim_flash();
    if (flash_offs + count > SIM_FLASH_SIZE || (flash_offs % FLASH_SECTOR_SIZE)) {
        fprintf(stderr, "sim: erase at 0x%08x of %zu bytes is not a sector\n", flash_offs, count);
        exit(1);
    }
    memset(image + flash_offs, 0xff, count);
}

void flash_range_program(uint32_t flash_offs, const uint8_t *data, size_t count) {
    uint8_t *image = sim_flash();
    if (flash_offs + count > SIM_FLASH_SIZE) {
        fprintf(stderr, "sim: program past the end of the flash\n");
        exit(1);
    }
    /* A program can only clear bits; every byte lands as data AND what was
       already there. Set 0xff and an unerased write does nothing. */
    for (size_t i = 0; i < count; i++)
        image[flash_offs + i] &= data[i];
}

/* ================================================== *
 * Clock
 * ================================================== */

static uint64_t now_us;

uint64_t sim_clock_us(void) {
    return now_us;
}

void sim_clock_advance_us(uint64_t us) {
    now_us += us;
}

uint64_t time_us_64(void) {
    /* A microsecond for the read: the firmware's spin-waits are all "until the
       clock passes something", and on a host nothing else moves the clock. */
    return now_us++;
}

uint32_t time_us_32(void) {
    return (uint32_t)time_us_64();
}

absolute_time_t get_absolute_time(void) {
    return time_us_64();
}

uint32_t to_ms_since_boot(absolute_time_t t) {
    return (uint32_t)(t / 1000u);
}

uint64_t to_us_since_boot(absolute_time_t t) {
    return t;
}

int64_t absolute_time_diff_us(absolute_time_t from, absolute_time_t to) {
    return (int64_t)to - (int64_t)from;
}

void sleep_ms(uint32_t ms) {
    now_us += (uint64_t)ms * 1000u;
}

void sleep_us(uint64_t us) {
    now_us += us;
}

void busy_wait_ms(uint32_t ms) {
    sleep_ms(ms);
}

void busy_wait_us(uint64_t us) {
    sleep_us(us);
}

bool set_sys_clock_khz(uint32_t freq_khz, bool required) {
    (void)freq_khz;
    (void)required;
    return true;
}

void check_sys_clock_khz(uint32_t freq_khz, bool *out_ok, bool *out_uses_pll) {
    (void)freq_khz;
    if (out_ok)
        *out_ok = true;
    if (out_uses_pll)
        *out_uses_pll = false;
}

/* ================================================== *
 * Queues, locks, interrupts
 * ================================================== */

void queue_init(queue_t *q, unsigned int element_size, unsigned int element_count) {
    q->element_size = element_size;
    q->element_count = element_count;
    q->head = q->tail = q->level = 0;
    q->buffer = calloc(element_count, element_size);
}

void queue_free(queue_t *q) {
    free(q->buffer);
    q->buffer = NULL;
}

bool queue_try_add(queue_t *q, const void *data) {
    if (!q->buffer || q->level == q->element_count)
        return false;
    memcpy(q->buffer + q->tail * q->element_size, data, q->element_size);
    q->tail = (q->tail + 1) % q->element_count;
    q->level++;
    return true;
}

bool queue_try_remove(queue_t *q, void *data) {
    if (!q->buffer || q->level == 0)
        return false;
    memcpy(data, q->buffer + q->head * q->element_size, q->element_size);
    q->head = (q->head + 1) % q->element_count;
    q->level--;
    return true;
}

bool queue_try_peek(queue_t *q, void *data) {
    if (!q->buffer || q->level == 0)
        return false;
    memcpy(data, q->buffer + q->head * q->element_size, q->element_size);
    return true;
}

bool queue_is_empty(queue_t *q) {
    return q->level == 0;
}

bool queue_is_full(queue_t *q) {
    return q->level == q->element_count;
}

unsigned int queue_get_level(queue_t *q) {
    return (unsigned int)q->level;
}

uint32_t save_and_disable_interrupts(void) {
    return 0;
}

void restore_interrupts(uint32_t status) {
    (void)status;
}

void critical_section_init(critical_section_t *cs) {
    cs->entered = 0;
}

void critical_section_init_with_lock_num(critical_section_t *cs, unsigned int lock_num) {
    (void)lock_num;
    critical_section_init(cs);
}

void critical_section_deinit(critical_section_t *cs) {
    cs->entered = 0;
}

void critical_section_enter_blocking(critical_section_t *cs) {
    cs->entered++;
}

void critical_section_exit(critical_section_t *cs) {
    cs->entered--;
}

void sem_init(sem_t *sem, int16_t initial_permits, int16_t max_permits) {
    (void)max_permits;
    sem->permits = initial_permits;
}

void sem_reset(sem_t *sem, int16_t permits) {
    sem->permits = permits;
}

void sem_release(sem_t *sem) {
    sem->permits++;
}

void sem_acquire_blocking(sem_t *sem) {
    if (sem->permits > 0)
        sem->permits--;
}

bool sem_acquire_timeout_ms(sem_t *sem, uint32_t ms) {
    (void)ms;
    if (sem->permits <= 0)
        return false;
    sem->permits--;
    return true;
}

bool sem_try_acquire(sem_t *sem) {
    return sem_acquire_timeout_ms(sem, 0);
}

int16_t sem_get_available(sem_t *sem) {
    return (int16_t)sem->permits;
}

void mutex_init(mutex_t *m) {
    m->locked = 0;
}

void mutex_enter_blocking(mutex_t *m) {
    m->locked = 1;
}

bool mutex_try_enter(mutex_t *m, uint32_t *owner) {
    (void)owner;
    m->locked = 1;
    return true;
}

bool mutex_enter_timeout_ms(mutex_t *m, uint32_t ms) {
    (void)ms;
    m->locked = 1;
    return true;
}

void mutex_exit(mutex_t *m) {
    m->locked = 0;
}

/* ================================================== *
 * Registers the firmware reads directly
 * ================================================== */

usb_hw_t sim_usb_hw;
sio_hw_t sim_sio_hw = {.gpio_hi_in = 0xffffffffu};
ioqspi_hw_t sim_ioqspi_hw;
watchdog_hw_t sim_watchdog_hw;
dma_hw_t sim_dma_hw;
uart_hw_t sim_uart0_hw;
root_port_t sim_root_port;

static uart_inst_t uart0_instance = {.id = 0};
static uart_inst_t uart1_instance = {.id = 1};
uart_inst_t *uart0 = &uart0_instance;
uart_inst_t *uart1 = &uart1_instance;

uart_inst_t *uart_init(uart_inst_t *uart, uint32_t baudrate) {
    (void)baudrate;
    return uart;
}

void uart_set_translate_crlf(uart_inst_t *uart, bool enabled) {
    (void)uart;
    (void)enabled;
}

void uart_set_hw_flow(uart_inst_t *uart, bool cts, bool rts) {
    (void)uart;
    (void)cts;
    (void)rts;
}

void uart_set_format(uart_inst_t *uart, uint32_t data_bits, uint32_t stop_bits, int parity) {
    (void)uart;
    (void)data_bits;
    (void)stop_bits;
    (void)parity;
}

void uart_set_fifo_enabled(uart_inst_t *uart, bool enabled) {
    (void)uart;
    (void)enabled;
}

/* GPIO: pins keep a level the harness may set, so the board's autoprobe sees
   a board A or a board B on demand. */
static bool gpio_level[30];
static bool gpio_held[30];

void sim_gpio_hold(uint8_t pin, bool level) {
    if (pin < 30) {
        gpio_held[pin] = true;
        gpio_level[pin] = level;
    }
}

void gpio_init(uint gpio) {
    (void)gpio;
}

void gpio_set_dir(uint gpio, bool out) {
    (void)gpio;
    (void)out;
}

void gpio_put(uint gpio, bool value) {
    if (gpio < 30)
        gpio_level[gpio] = value;
}

bool gpio_get(uint gpio) {
    return gpio < 30 ? gpio_level[gpio] : false;
}

void gpio_set_function(uint gpio, int fn) {
    (void)gpio;
    (void)fn;
}

void gpio_pull_up(uint gpio) {
    if (gpio < 30 && !gpio_held[gpio])
        gpio_level[gpio] = true;
}

void gpio_pull_down(uint gpio) {
    if (gpio < 30 && !gpio_held[gpio])
        gpio_level[gpio] = false;
}

void gpio_disable_pulls(uint gpio) {
    (void)gpio;
}

/* DMA: channels are handed out and nothing moves. */
static int dma_next_channel;

int dma_claim_unused_channel(bool required) {
    (void)required;
    if (dma_next_channel >= 12)
        return -1;
    return dma_next_channel++;
}

dma_channel_config dma_channel_get_default_config(unsigned int channel) {
    dma_channel_config config = {.channel = (int)channel};
    return config;
}

void channel_config_set_transfer_data_size(dma_channel_config *c, int size) {
    (void)c;
    (void)size;
}

void channel_config_set_read_increment(dma_channel_config *c, bool incr) {
    (void)c;
    (void)incr;
}

void channel_config_set_write_increment(dma_channel_config *c, bool incr) {
    (void)c;
    (void)incr;
}

void channel_config_set_dreq(dma_channel_config *c, unsigned int dreq) {
    (void)c;
    (void)dreq;
}

void channel_config_set_ring(dma_channel_config *c, bool write, unsigned int size_bits) {
    (void)c;
    (void)write;
    (void)size_bits;
}

void channel_config_set_chain_to(dma_channel_config *c, unsigned int chain_to) {
    (void)c;
    (void)chain_to;
}

void dma_channel_configure(unsigned int channel, const dma_channel_config *config,
                           volatile void *write_addr, const volatile void *read_addr,
                           unsigned int transfer_count, bool trigger) {
    (void)channel;
    (void)config;
    (void)write_addr;
    (void)read_addr;
    (void)transfer_count;
    (void)trigger;
}

void dma_channel_start(unsigned int channel) {
    (void)channel;
}

bool dma_channel_is_busy(unsigned int channel) {
    (void)channel;
    return false;
}

void dma_channel_transfer_from_buffer_now(unsigned int channel, const volatile void *read_addr,
                                          unsigned int transfer_count) {
    (void)channel;
    (void)read_addr;
    (void)transfer_count;
}

dma_channel_hw_t *dma_channel_hw_addr(unsigned int channel) {
    return &sim_dma_hw.ch[channel % 12];
}

/* Watchdog, reset, rand, unique id, multicore */
void watchdog_update(void) {
}

void watchdog_enable(uint32_t delay_ms, bool pause_on_debug) {
    (void)delay_ms;
    (void)pause_on_debug;
}

bool watchdog_caused_reboot(void) {
    return false;
}

static bool reboot_requested;

bool sim_reboot_requested(void) {
    return reboot_requested;
}

void reset_usb_boot(uint32_t usb_activity_gpio_pin_mask, uint32_t disable_interface_mask) {
    (void)usb_activity_gpio_pin_mask;
    (void)disable_interface_mask;
    reboot_requested = true;
}

static uint64_t rand_state = 0x2545F4914F6CDD1DULL;

static uint64_t next_rand(void) {
    rand_state ^= rand_state << 13;
    rand_state ^= rand_state >> 7;
    rand_state ^= rand_state << 17;
    return rand_state;
}

uint32_t get_rand_32(void) {
    return (uint32_t)next_rand();
}

uint64_t get_rand_64(void) {
    return next_rand();
}

void pico_get_unique_board_id_string(char *id_out, uint len) {
    const char *id = "sim0000000000001";
    if (len)
        snprintf(id_out, len, "%s", id);
}

static void (*core1_entry)(void);

void multicore_launch_core1(void (*entry)(void)) {
    /* Recorded, not run: the harness drives one core, on purpose. */
    core1_entry = entry;
}

void multicore_reset_core1(void) {
    core1_entry = NULL;
}

/* PIO-USB: one root port, whose state the harness sets. */
void pio_usb_host_port_reset_start(uint8_t port_id) {
    (void)port_id;
}

void pio_usb_host_port_reset_end(uint8_t port_id) {
    (void)port_id;
}

/* ================================================== *
 * TinyUSB, device side: the reports the firmware sends
 * ================================================== */

typedef struct {
    uint8_t itf;
    uint8_t report_id;
    uint16_t length;
    uint8_t data[64];
} sim_report_t;

#define SIM_MAX_REPORTS 4096
static sim_report_t sim_reports[SIM_MAX_REPORTS];
static unsigned int sim_report_count;

static bool usb_mounted = true;
static bool usb_ready = true;

void sim_usb_set_mounted(bool mounted) {
    usb_mounted = mounted;
}

void sim_usb_set_ready(bool ready) {
    usb_ready = ready;
}

void sim_usb_reset_reports(void) {
    sim_report_count = 0;
}

unsigned int sim_usb_report_count(void) {
    return sim_report_count;
}

bool sim_usb_report_get(unsigned int index, uint8_t *itf, uint8_t *report_id, uint8_t *data,
                        uint16_t *length) {
    if (index >= sim_report_count)
        return false;
    const sim_report_t *r = &sim_reports[index];
    if (itf)
        *itf = r->itf;
    if (report_id)
        *report_id = r->report_id;
    if (length)
        *length = r->length;
    if (data)
        memcpy(data, r->data, r->length);
    return true;
}

bool tud_init(uint8_t rhport) {
    (void)rhport;
    return true;
}

bool tud_inited(void) {
    return true;
}

bool tud_mounted(void) {
    return usb_mounted;
}

bool tud_suspended(void) {
    return false;
}

bool tud_remote_wakeup(void) {
    return true;
}

void tud_task_ext(uint32_t timeout_ms, bool in_isr) {
    (void)timeout_ms;
    (void)in_isr;
}

bool tud_hid_n_ready(uint8_t instance) {
    (void)instance;
    return usb_ready;
}

uint8_t tud_hid_n_get_protocol(uint8_t instance) {
    (void)instance;
    return HID_PROTOCOL_REPORT;
}

bool tud_hid_n_report(uint8_t instance, uint8_t report_id, void const *report, uint16_t len) {
    if (sim_report_count >= SIM_MAX_REPORTS || !usb_ready)
        return true;
    sim_report_t *slot = &sim_reports[sim_report_count++];
    slot->itf = instance;
    slot->report_id = report_id;
    slot->length = len > sizeof slot->data ? (uint16_t)sizeof slot->data : len;
    memcpy(slot->data, report, slot->length);
    return true;
}

bool tud_hid_n_keyboard_report(uint8_t instance, uint8_t report_id, uint8_t modifier,
                               uint8_t keycode[6]) {
    uint8_t report[8] = {modifier, 0, keycode[0], keycode[1], keycode[2],
                         keycode[3], keycode[4], keycode[5]};
    return tud_hid_n_report(instance, report_id, report, sizeof report);
}

bool tud_msc_set_sense(uint8_t lun, uint8_t sense_key, uint8_t add_sense_code,
                       uint8_t add_sense_qualifier) {
    (void)lun;
    (void)sense_key;
    (void)add_sense_code;
    (void)add_sense_qualifier;
    return true;
}

void dcd_event_handler(dcd_event_t const *event, bool in_isr) {
    (void)event;
    (void)in_isr;
}

/* ================================================== *
 * TinyUSB, host side: a keyboard and a mouse, attached
 * ================================================== */

bool tuh_init(uint8_t rhport) {
    (void)rhport;
    return true;
}

bool tuh_inited(void) {
    return true;
}

bool tuh_configure(uint8_t rhport, uint32_t cfg_id, const void *cfg_param) {
    (void)rhport;
    (void)cfg_id;
    (void)cfg_param;
    return true;
}

void tuh_task_ext(uint32_t timeout_ms, bool in_isr) {
    (void)timeout_ms;
    (void)in_isr;
}

bool tuh_mounted(uint8_t daddr) {
    sim_root_port.connected = true;
    return daddr != 0;
}

bool tuh_hid_receive_report(uint8_t dev_addr, uint8_t idx) {
    (void)dev_addr;
    (void)idx;
    return true;
}

uint8_t tuh_hid_interface_protocol(uint8_t dev_addr, uint8_t idx) {
    (void)dev_addr;
    (void)idx;
    return HID_PROTOCOL_REPORT;
}

uint8_t tuh_hid_get_protocol(uint8_t dev_addr, uint8_t idx) {
    (void)dev_addr;
    (void)idx;
    return HID_PROTOCOL_REPORT;
}

bool tuh_hid_set_protocol(uint8_t dev_addr, uint8_t idx, uint8_t protocol) {
    (void)dev_addr;
    (void)idx;
    (void)protocol;
    return protocol == HID_PROTOCOL_REPORT;
}

bool tuh_hid_set_report(uint8_t dev_addr, uint8_t idx, uint8_t report_id, uint8_t report_type,
                        void *report, uint16_t len) {
    (void)dev_addr;
    (void)idx;
    (void)report_id;
    (void)report_type;
    (void)report;
    (void)len;
    return true;
}

void tuh_hid_set_default_protocol(uint8_t protocol) {
    (void)protocol;
}
