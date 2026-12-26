/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/* Bounded cursor-transition evidence preserved across reboots (#28, #102). */
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* Covers the complete 30 ms re-anchor window at the 2 kHz mouse task rate,
   plus the query and terminal lifecycle records that bracket it. */
#define DH_CURSOR_TRACE_CAPACITY 64u
#define DH_CURSOR_TRACE_MAGIC 0x44544331u /* "DTC1" */

/* dh_cursor_trace_record_t.state wire layout; mirrored by the config page. */
#define DH_CURSOR_TRACE_OUTPUT_SHIFT 0u
#define DH_CURSOR_TRACE_SCREEN_SHIFT 1u
#define DH_CURSOR_TRACE_DIRECTION_SHIFT 4u
#define DH_CURSOR_TRACE_PHASE_SHIFT 7u
#define DH_CURSOR_TRACE_RELATIVE_SHIFT 10u
#define DH_CURSOR_TRACE_TRANSITION_SHIFT 11u

typedef enum {
    DH_CURSOR_TRACE_INPUT = 1,
    DH_CURSOR_TRACE_DECISION,
    DH_CURSOR_TRACE_QUERY,
    DH_CURSOR_TRACE_RESPONSE,
    DH_CURSOR_TRACE_PLACE,
    DH_CURSOR_TRACE_SWITCH,
    DH_CURSOR_TRACE_CANCEL,
    DH_CURSOR_TRACE_TIMEOUT,
    /*
     * Not cursor events: the board's own USB host bringing up the keyboard
     * and mouse plugged into it (#102). The ring survives a reboot, which is
     * the one thing a dead-after-boot keyboard needs a log to do. Fields:
     * BOOT      query_id bit0 = booting into config mode, bit1 = the
     *           watchdog reset the board, bit2 = the firmware meant to
     *           reboot. bit1 without bit2 is a hang. All clear:
     *           power-on or a flash.
     * HID_MOUNT query_id = dev_addr, move_x = instance, move_y = itf protocol
     *           (1 keyboard, 2 mouse, 0 none); direction bit0 = keyboard seen,
     *           bit1 = mouse seen; transition 1 = report polling started,
     *           2 = it refused, 3 = rejected by the bounds guard.
     * HID_UNMOUNT the same three, no outcome.
     * DEV_MOUNT / DEV_UNMOUNT query_id = dev_addr: the device itself, after
     *           enumeration and before any class driver claims it. A DEV_MOUNT
     *           with no HID_MOUNT behind it is a descriptor the HID driver
     *           refused; a boot with neither is an enumeration that never
     *           finished.
     * HOST_REPLUG query_id = pulls this run, this one included: the firmware
     *           emulated a cable pull because the port read attached and
     *           nothing had mounted (dh_host_replug.h).
     * SLEEP_SYNC query_id = what happened (dh_sleep_sync_trace_t), move_x =
     *           its value, move_y = seconds since boot (wraps after 9 h), so
     *           the records line up with the computers' logs (#296).
     */
    DH_CURSOR_TRACE_BOOT,
    DH_CURSOR_TRACE_HID_MOUNT,
    DH_CURSOR_TRACE_HID_UNMOUNT,
    DH_CURSOR_TRACE_DEV_MOUNT,
    DH_CURSOR_TRACE_DEV_UNMOUNT,
    DH_CURSOR_TRACE_HOST_REPLUG,
    DH_CURSOR_TRACE_SLEEP_SYNC,
    /* A helper refused a placement the board was owed (#324). query_id is
       the reason, move_x the output, move_y the target screen, direction the
       original travel, transition the refusal outcome below. */
    DH_CURSOR_TRACE_REFUSED,
} dh_cursor_trace_event_t;

typedef enum {
    DH_CURSOR_TRACE_REFUSAL_STALE = 0,
    DH_CURSOR_TRACE_REFUSAL_WALKED = 1,
} dh_cursor_trace_refusal_outcome_t;

/* SLEEP_SYNC's query_id, and what its move_x holds. */
typedef enum {
    DH_SLEEP_SYNC_TRACE_HELPER_SAYS = 1, /* 1 asleep, 0 awake */
    DH_SLEEP_SYNC_TRACE_SLEEP_SENT,      /* 0 */
    DH_SLEEP_SYNC_TRACE_SLEEP_RECEIVED,  /* 1 System Sleep pressed */
    DH_SLEEP_SYNC_TRACE_WAKE_SENT,       /* 1 this computer was suspended */
    DH_SLEEP_SYNC_TRACE_WAKE_RECEIVED,   /* bit0 suspended, bit1 remote wakeup signalled */
    /* This board's USB device link to its computer (#295). */
    DH_SLEEP_SYNC_TRACE_USB_SUSPEND,     /* 1 the host allows remote wakeup */
    DH_SLEEP_SYNC_TRACE_USB_RESUME,      /* 0 */
    DH_SLEEP_SYNC_TRACE_STALE_SUSPEND,   /* the frame number: frames moved, flag cleared */
    DH_SLEEP_SYNC_TRACE_KEY_BLOCKED,     /* bit0 mounted, bit1 suspended: a key waited 1 s;
                                            mounted and not suspended = its endpoint is busy */
    DH_SLEEP_SYNC_TRACE_USB_MOUNT,       /* 1 mounted, 0 unmounted (a re-enumeration) */
    /* The peer's heartbeat changed its word about its computer (#304). */
    DH_SLEEP_SYNC_TRACE_OTHER_ASLEEP,    /* 1 this board is the active output */
    DH_SLEEP_SYNC_TRACE_OTHER_AWAKE,     /* 1 this board is the active output */
    DH_SLEEP_SYNC_TRACE_IDLE_SLEEP,      /* minutes: Sleep when idle pressed System Sleep here (#303) */
} dh_sleep_sync_trace_t;

/* Twelve bytes so one config response can carry either six-byte half. */
typedef struct {
    uint8_t event;
    uint8_t query_id;
    int16_t move_x;
    int16_t move_y;
    int16_t pointer_x;
    int16_t pointer_y;
    uint16_t state;
} dh_cursor_trace_record_t;

typedef struct {
    uint32_t magic;
    uint8_t head;
    uint8_t count;
    uint16_t reserved;
    dh_cursor_trace_record_t records[DH_CURSOR_TRACE_CAPACITY];
} dh_cursor_trace_t;

void dh_cursor_trace_init(dh_cursor_trace_t *trace, bool preserve);
void dh_cursor_trace_append(dh_cursor_trace_t *trace, dh_cursor_trace_record_t record);
size_t dh_cursor_trace_count(const dh_cursor_trace_t *trace);
bool dh_cursor_trace_read(const dh_cursor_trace_t *trace, size_t index,
                          dh_cursor_trace_record_t *record);
