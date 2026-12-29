// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

use deskhop_helper::host_sleep::HostSleep;

const SUSPEND: u32 = 0x4;
const RESUME_SUSPEND: u32 = 0x7;
const RESUME_AUTOMATIC: u32 = 0x12;
const POWER_SETTING_CHANGE: u32 = 0x8013;

#[test]
fn only_a_user_wake_clears_sleep_and_a_new_session_reports_awake() {
    let mut host = HostSleep::default();
    assert_eq!(host.power(SUSPEND), Some(1));
    assert_eq!(host.power(RESUME_AUTOMATIC), None);
    assert_eq!(host.power(POWER_SETTING_CHANGE), None);
    assert_eq!(host.session_started(), None);
    assert_eq!(host.power(RESUME_SUSPEND), Some(0));
    assert_eq!(host.session_started(), Some(0));

    let fresh = HostSleep::default();
    assert_eq!(fresh.session_started(), Some(0));
}
