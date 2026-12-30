# Windows Rust helper parity contract

This file is the implementation checklist for replacing the C++ Windows helper.
The Rust helper must preserve every user-visible and wire-visible behaviour
listed here before it replaces the C++ executable in a release.

The protocol and session decisions remain in `src/core` and are compiled as C
through a small FFI seam. The Rust crate owns only the Windows platform and
the joining code. Reimplementing those shared rules in Rust would create a
second state machine that can disagree with the firmware and the macOS helper.

## Required behaviour

| Area | Required behaviour | Existing baseline | Rust simulator/verification |
| --- | --- | --- | --- |
| Device discovery | Find the paired board by USB identity, take every channel or none, release and rescan after removal or config-mode enumeration, and recover without restarting the helper. | `channel_discovery_test`, `hid_transport.cpp` | Fake HID backend with hot-plug, partial acquisition, config-mode transitions, and stale enumeration |
| Session | Hello, protocol/build negotiation, P-256 pairing, correlated replies, replay window, heartbeat, liveness, capped reconnect backoff, slow/fast reconnect reporting, host-sleep grace, and peer-helper status. | Shared `src/core/dh_helper.c`, Swift and C++ bindings | Two-helper simulated board path with packet loss, reordering, replay, malformed frames, and reconnect |
| Cursor placement | Answer every position query immediately, resolve the configured monitor chain, place and verify the cursor, refuse secure desktop/higher-integrity/unknown monitor/clamped movement with `PLACE_REFUSED`, and never retry a refusal. | `cursor_placement_test` | Fake display topology and cursor that can refuse, clamp, change scaling, and enter secure desktop |
| Clipboard text | Preserve UTF-8 text byte-for-byte, avoid echo loops, follow board direction toggles and size cap, and recover a dropped session. | `clip_service_test`, `clipboard_copy_test`, `clipboard_update_test` | Simulated clipboards and two helpers across a lossy board |
| Clipboard images | Capture clipboard image precedence, preserve PNG/DIB dimensions/alpha/row order, prefetch large images, install/cancel lazy paste placeholders, and publish PNG plus DIB/DIBv5 representations. | `clipboard_image_test`, `clip_service_test` | Fake native image clipboard plus golden PNG/DIB vectors |
| Clipboard bundle | Carry text together with its image in one sealed bundle and publish both in one native clipboard write; fall back when one part is unusable. | Shared `dh_bundle.c`, `clip_service_test` | Golden bundle round-trip and simulated pasteboard |
| File transfer | Preserve the file list and boundaries, keep copy lazy, ask on the paste side above 1 MB, auto-accept at or below 1 MB, retry lost control frames/chunks, seal payloads, cancel without delivering partial files, reject over-cap sets, avoid name collisions, and publish Windows files through repeatable OLE virtual streams with `CF_HDROP` fallback. Virtual clipboard data has no time-based expiry. | `clip_service_test`, `file_read_test`, shared `dh_xfer.c`, `dh_file_list.c`; C++ helper temp-file publication is the fallback reference | Two-helper simulator for multiple files, stalls, corruption, cancellation, shrink/grow, Unicode names, collisions, and process restart; fake and real OLE lifetime tests plus fallback path tests |
| Secrets and sealing | Prefer a persisted non-exportable CNG TPM identity for a new Windows helper, preserve existing DPAPI identities without migration, keep the pinned board key in DPAPI, use Windows CNG AES-256-GCM for helper-to-helper sealed payloads, and never fall back to cleartext. | `seal_test`, `secret_store.cpp` | Identity policy tests, DPAPI fallback tests, fixed-vector TPM/CNG adapter tests, and Windows integration tests against CNG |
| Configuration service | Serve the embedded page on loopback, implement `/api/state` and field actions, serialize one board request at a time, reject stale/mismatched answers, time out, and support reads, writes, save, services, and traces. | `config_api_test`, `config_service_test`, `config_http_test` | Loopback HTTP simulator and fake board answer queue |
| Firmware update | Parse UF2, validate image/version/CRC, push page-by-page at the board-reported offset, report progress, stop on refusal/short image, and verify the resulting version. | `fw_image_test`, `fw_push_test` | Simulated board with offset refusals, corruption, retry, and successful reboot |
| Presence | Keep a permanent tray entry with state words, peer status, file questions, progress, firmware progress, paired/off/attention icons, DPI-aware percentage digits, menus, notifications, and taskbar promotion. | `words_test`, `tray.cpp` | Recorded presence actions and menu decisions; Windows smoke test for actual shell integration |
| Autostart | Try logon task, run key, then Startup shortcut; persist the first success; detect whether it fired; rewrite the entry when the portable executable moves. | `autostart_ladder_test`, `autostart.cpp` | Registry/task/file adapters behind a fake and a Windows integration smoke test |
| Host lifecycle | Report sleep and user wake to the board, handle device changes and power broadcasts, and keep timers wrap-safe. | `host_sleep_test`, `main.cpp` | Fake wall clock across 32-bit wrap plus Windows power-message adapter |
| Debug logging | Off by default and writes nothing while off; persist the setting; trim at 5 MB on start; include reconnect/transfer evidence and preserve the log while another process has it open. | `debug_logging_test` | Temporary-directory tests including held-open files |
| Single instance | The second normal launch exits without taking a second channel; explicit stop still works. | `main.cpp` | Simulated process registry plus Windows named-mutex smoke test |
| Release properties | One unsigned elevated-free executable with embedded manifest/resources, no runtime or installer, inbox Windows libraries only, and no network dependency at runtime. | ADR-0006, `version_info_test` | Artifact inspection and clean Windows VM smoke test |

## Simulator scenarios

The simulator is an in-process fake Windows computer plus fake board channel. It
uses the real shared C session, seal, transfer, file-list, and cursor helpers,
not replacement policy code.

1. First launch discovers a normal-mode board, acquires all channels, negotiates
   a session, and reports connected.
2. Pairing stores the board key, survives restart, detects identity replacement,
   and rejects unrelated boards.
3. A dropped report, reordered report, replayed frame, corrupted frame, and
   temporarily refused write produce the same recovery class as the shared core
   and never show a false healthy session.
4. Cut/copy/paste of text, PNG, DIB-backed images, bundles, one file, several
   files, and files larger than 1 MB cross between two Rust helpers. A
   completed Windows file set can be opened repeatedly without rewriting the
   payload and remains available until replacement or helper shutdown.
5. Stalled credits, lost offers, lost accepts, lost chunks, a full-size window,
   cancellation, a shrinking or growing source file, and a session loss leave
   no partial file published.
6. Cursor query and placement cover successful placement, secure desktop,
   higher-integrity foreground, unknown monitor, clamped movement, and the
   monitoring-chain order used for multi-monitor placement.
7. Configuration reads/writes/save/service/trace and firmware upload use one
   request in flight and reject late and mismatched answers.
8. Device removal, config-mode reboot, helper sleep/wake, port refusal, and
   process restart converge to the expected state without manual recovery.

## Completion gate

The Rust executable can become the published Windows helper only when:

- every row above has simulator or Windows adapter coverage;
- all existing C++ helper tests remain readable as a behavioural reference and
  have an equivalent Rust check;
- the shared C core is still compiled as C11 and is not copied into Rust;
- Rust tests run on Linux for the simulator and on Windows/MSVC for platform
  integration;
- the release executable has no non-inbox runtime dependency;
- code review and the adversarial review find no unresolved parity gap.
