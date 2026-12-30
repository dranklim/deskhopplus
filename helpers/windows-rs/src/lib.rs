// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Windows helper platform implementation.
//!
//! Protocol decisions stay in the shared C core. This crate owns their Rust
//! bindings, the simulated seams used by deterministic tests, and the real
//! Windows adapters.

pub mod autostart;
pub mod autostart_ladder;
pub mod bundle;
pub mod clip;
pub mod clipboard_host;
pub mod clipboard_image;
pub mod clipboard_logic;
pub mod config_api;
pub mod config_http;
pub mod config_service;
pub mod core;
pub mod cursor;
pub mod debug_logging;
pub mod file_naming;
pub mod file_read;
pub mod file_store;
pub mod fw_image;
pub mod fw_push;
pub mod fw_update;
pub mod hid_transport;
pub mod host_sleep;
pub mod output_dispatch;
pub mod runtime;
pub mod secret_store;
pub mod session;
pub mod simulator;
pub mod single_instance;
pub mod tray_model;
pub mod virtual_clipboard;
pub mod virtual_ole;
pub mod windows_adapters;
pub mod windows_app;
pub mod windows_autostart;
pub mod windows_identity;
pub mod windows_tray;
pub mod words;

pub use session::{HelperSession, SessionOutput};
