// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#[cfg(not(windows))]
#[test]
fn the_linux_binary_explains_that_the_helper_is_windows_only() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_deskhop-helper"))
        .output()
        .expect("the test executable must launch");

    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("deskhop-helper is a Windows executable")
    );
}

#[cfg(windows)]
#[test]
fn the_windows_binary_bootstraps_and_closes_cleanly() {
    use std::ptr;
    use std::time::Duration;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};
    use windows_sys::core::w;

    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_deskhop-helper"))
        .spawn()
        .expect("the helper executable must launch");
    std::thread::sleep(Duration::from_secs(2));
    let window = unsafe { FindWindowW(w!("deskhopplus_helper"), ptr::null()) };
    assert!(!window.is_null(), "the helper did not create its window");
    assert_ne!(
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) },
        0,
        "the helper did not accept WM_CLOSE"
    );

    let status = child.wait().expect("the helper must exit after WM_CLOSE");
    assert!(status.success(), "the helper exited with {status}");
}
