// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    std::process::exit(deskhop_helper::windows_app::run());

    #[cfg(not(windows))]
    {
        eprintln!("deskhop-helper is a Windows executable");
        std::process::exit(2);
    }
}
