# DeskHopPlus Windows helper (Rust)

This crate builds the shipping Windows helper and its platform-neutral simulator. It preserves the
one-executable, no-install contract in [ADR-0006](../../docs/adr/0006-windows-helper-no-install.md)
and keeps the protocol state machines in the shared C11 core under `src/core`.

## What it supports

- HID discovery, all-channel acquisition, hot-plug recovery, and config-mode transitions.
- Pairing, authenticated sessions, reconnect/liveness handling, sleep reporting, and peer status.
- Text, PNG/DIB images, bundles, file offers, acceptance, retries, cancellation, and collision-safe
  file delivery. Completed Windows file sets use repeatable OLE virtual-file streams by default,
  with `CF_HDROP` as the compatibility fallback.
- Immediate cursor queries, secure-desktop and higher-integrity refusal, `PLACE_REFUSED`, and
  monitor-chain placement.
- The local configuration page, firmware update, tray presence, notifications, autostart, debug
  logging, single instance, TPM-backed CNG identity with explicit DPAPI fallback, DPAPI board-key
  storage, and CNG AES-256-GCM.

The implementation checklist and covered scenarios are in
[`PARITY.md`](PARITY.md).

## File clipboard delivery

A completed file set is held as one in-memory `VirtualFileSet`. On the Windows paste side, OLE
exposes `FileGroupDescriptorW` plus an independent `FileContents` stream per file. Applications can
paste the same set repeatedly; there is no time-based expiry. A generation remains usable until the
clipboard is replaced or the helper exits or restarts. Replacement retires the generation for new
readers while allowing an already-open stream to finish.

The normal path does not create temporary files. If OLE publication is unavailable, the helper
materializes the same set under `%TEMP%\deskhopplus` and publishes `CF_HDROP`. That fallback recreates
plaintext files, and startup garbage collection keeps only the newest materialized set.

Virtual files reduce temporary-file exposure and whole-file copying; they are not a same-user
confidentiality boundary. Windows clipboard-format listeners can still read public formats, and the
operating system may page helper memory to disk. The helper-to-helper seal protects traffic between
computers, not data after it is published to the local clipboard.

## Build and test

The release build needs Windows, MSVC, and a current stable Rust toolchain:

```powershell
cargo test --locked --manifest-path helpers/windows-rs/Cargo.toml --all-targets
cargo clippy --locked --manifest-path helpers/windows-rs/Cargo.toml --all-targets -- -D warnings
cargo build --locked --manifest-path helpers/windows-rs/Cargo.toml --release --bin deskhop-helper
```

The simulator also runs on Linux without Windows:

```shell
cargo test --locked --manifest-path helpers/windows-rs/Cargo.toml --all-targets
cargo clippy --locked --manifest-path helpers/windows-rs/Cargo.toml --all-targets -- -D warnings
```

The Windows executable is written to
`helpers/windows-rs/target/release/deskhop-helper.exe`. Repository Cargo configuration statically
links the MSVC CRT, and `build.rs` compiles the shared C core and Windows resources with MSVC.

The simulator exercises the production shared C state machines with in-process Windows and board
seams. Windows-only integration tests additionally cover DPAPI, CNG, embedded resources, the
named mutex, and the real `HKCU\...\Run` autostart adapter. CI launches the release executable,
checks that a second instance exits, inspects its PE imports for a redistributable runtime, and
builds and runs the retained C++ helper and host suites as behavioural references.
