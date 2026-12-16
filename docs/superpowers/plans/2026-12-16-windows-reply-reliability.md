# Windows reply reliability implementation plan

> **For agentic workers:** Use superpowers:subagent-driven-development or superpowers:executing-plans. Keep the real inbox and installed Runtime untouched.

**Goal:** A Windows Jcode Agent can answer questions about a read-only fixture project, or explain where its turn failed without disclosing private data or replaying actions.

**Architecture:** The existing Worker owns turn evidence and the delivery journal. The Daemon projects a bounded last result only alongside an authorized workspace. Desktop uses private IPC v1; no SaaS, events, durable message or SQLite schema changes.

**Tech stack:** Agent Kit 0.3.10, Rust, Jcode, Tauri, React/Astryx. **Spec:** Approved P0–P1 Windows reply design, 2026-12-16, summarized in the checks below.

## Global constraints

- Keep the installer pin unchanged until a separate verified release. Use the existing isolated worktree, not the SaaS checkout. Do not publish or replace any installation.
- Never log provider bodies, stderr, file paths, messages or secrets. Keep existing limits and tool grants. Never rerun an ambiguous turn; retry only a provably unsent connection attempt before a tool runs.

### P0 — reproduce and isolate

- [x] Compare plain text, tool-free Jcode, list/read and a synthetic guide with unique facts on a temporary Windows checkout. Bound real model requests, use synthetic data only, and report only shapes and outcomes.
- [x] In `native-daemon/src/bin/worker_impl/jcode/` reproduce the Windows session owner mismatch and test that it stops the turn before launch. Exercise malformed, duplicated and interrupted traffic; retain fail-closed authorization and session confirmation.
- [x] Classify HTTP and transport failures in `native-daemon/src/llm.rs`. Preserve the existing passive device status. Use the same decoder to validate a manual, fixed synthetic tool exchange, never execute model-supplied commands.

### P0 — evidence and failure semantics

- [x] In `fixture.rs` and `registry.rs`, keep a private, bounded last turn keyed to the live binding and durable journal sequence. Include time, id, stage/code, safe HTTP status, tool count, elapsed time and retry safety. Test redaction, reassignment, failed and successful replacement, restart and interrupted ACK recovery.
- [x] Project evidence in `native-daemon/src/agents/worker.rs` only after the current owner, origin, grant, device and workspace checks. Do not conflate online, inbox readiness, model health and last execution.

### P1 — desktop and verification

- [x] Add a Human-session-gated fixed `POST /local/v1/model/check-tools` in `daemon.rs` and the matching Tauri operation `check_local_tools`. No free-form request fields, stale-session results, automatic calls or persisted sample data. Test rejection and success in Daemon and bridge suites.
- [x] Render optional last-turn details in Devices and an explicit, potentially billable synthetic test beside the model check. Test English/Chinese output, privacy, stale sessions, background refresh, Agent switches, unconfirmed results and older Daemons. Update troubleshooting docs.
- [x] Run `cargo test --locked --manifest-path native-daemon/Cargo.toml --features worker-candidate`, CLI and Tauri tests, `npm test`, `npm run build`, `npx astryx doctor --built dist` and `node scripts/sync-release-versions.mjs`. Check native Windows and macOS candidates and actual versions.

## Verification record — 2026-12-16

The 0.3.9 baseline used eight provider requests across four synthetic cases. The plain probe connected and the Jcode exchanges received complete model streams. The three Jcode cases still failed local session confirmation under an elevated Windows process: new session files belonged to Administrators rather than the user. This is a reproduced failure mode, **not** proof of the cause of the reported message. No original message was replayed. Candidate checks used offline or loopback fixtures, not the provider.

| Native ARM64 environment | Runtime + Worker | CLI | Desktop Rust | Jcode 1.5.0 loopback suite |
| --- | --- | --- | --- | --- |
| Windows 11 VM | 160 passed, 4 ignored | 31 passed | 12 passed | 16 passed |
| macOS | 257 passed, 11 ignored | 110 passed | 40 passed | 20 passed |

Jcode suites overlap the main suites. Windows ran the ordinary tests in the SSH process and the real Jcode loopback cases in a restricted user process. The existing junction test fails in that restricted process on both baseline and candidate; it passed in the ordinary suite. The guide verified two tool calls and the expected Chinese answer. A second, interrupted exchange stopped after one tool without replay. The macOS suite ran serially after a transient lock conflict in a parallel run. Live HTTPS smoke tests were not repeated.

Desktop: 130 frontend tests passed, production build passed, Astryx built-output checks 14 passed. The locally signed macOS app (build 103, Rust 1.100.1) passed signature verification. Windows executable metadata and macOS app metadata, plus both platforms' Runtime, Worker and CLI binaries, report 0.3.10. No installation, publication, notarization, pin update or live inbox acceptance was performed.
