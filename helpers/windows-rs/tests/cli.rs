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
