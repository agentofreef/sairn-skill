# Local Model Settings Implementation Plan

> **For agentic workers:** Use `superpowers:executing-plans` with the test-first checkpoints below.

**Goal:** Configure and verify the model used by local managed Jcode Agents from SAIRN Desktop.

**Architecture:** Share the resolver between the Daemon and Worker. Add typed, owner-local Desktop operations without new WebView capabilities. Keep provider credentials in the process environment or a private local file and keep upstream traffic inside the existing relay.

**Tech Stack:** Rust, native private IPC, Tauri v2, React/Astryx.

**Spec:** `docs/superpowers/specs/2026-12-09-local-model-settings-design.md`

## Global constraints

- Windows 11 and macOS 14+, existing authorized Worker boundaries; no changes to SaaS, agent permissions, or release infrastructure.
- Desktop default model takes priority over an environmental model; Agent-pinned provider files remain independent.
- Never send upstream keys to Jcode, the hosted API, status responses, or logs.

## Checkpoints

- [x] Resolver and local API: test `Store::resolve_with` with an env model and a saved override, redacted status, and a manual profile whose credential cannot be reused for a changed host. Implement `native-daemon/src/llm.rs` and `/local/v1/model` in `daemon.rs`. Run `cargo test --manifest-path native-daemon/Cargo.toml --lib`.
- [x] Worker: exercise the Anthropic adapter for text/tool turns and a malformed provider response. Use the resolver for new unpinned Jcode enrollments and preserve the existing validated bridge. Verify a provider change does not discard a ready reply or resume a session for the previous model. Run the native Worker suite with `--features worker-candidate`.
- [x] Desktop and onboarding: test the panel's empty and detected states, key input, and explicit save/check requests. Add **Devices → Local model** and the `sairn-init` handoff. Run `npm test` and `npm run build` in `desktop-tauri`, plus Agent Kit version sync and `git diff --check`.
