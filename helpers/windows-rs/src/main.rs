// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(windows)]
    {
        ExitCode::from(deskhop_helper::windows_app::run() as u8)
    }

    #[cfg(not(windows))]
    {
        eprintln!("deskhop-helper is a Windows executable");
        ExitCode::from(2)
    }
}
