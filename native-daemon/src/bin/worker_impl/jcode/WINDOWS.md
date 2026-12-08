# Windows Jcode

The `native-worker` ARM64 and x64 builds use the exact Jcode binary pinned by `SAIRN_WINDOWS_JCODE_SHA256` at build time. They send UTF-8 text through an anonymous stdin pipe to `run --json --stdin`. There is no argv fallback, Jcode server, or debug listener. The upstream Windows Jcode 1.4.0 binary lacks `--stdin`; use the patched build described in [build and publish](../../../../../docs/releasing.md). Production uses HTTPS for the SaaS and model provider; HTTP loopback is for an explicitly isolated fixture.

Run as a non-elevated user. Place `jcode.exe` and `auth.env` outside the repository, managed checkout, and Worker runtime. Use local NTFS with an owner-only provider directory and file, and no reparse points along the paths. Example for the loopback fixture only:

```dotenv
OPENAI_TOKEN=fixture-only
OPENAI_BASE_URL=http://127.0.0.1:<port>/v1
JCODE_MODEL=fixture-model
```

The loopback fixture handles `POST /v1/chat/completions` with `Authorization: Bearer fixture-only`. Return `text/event-stream`, one streamed text choice at index `0` finishing with `stop`, and `data: [DONE]`. The Worker supplies that synthetic bearer; Jcode itself receives no auth and connects only to the Worker model relay for this profile. The relay requires the exact Jcode process and TCP connection tuple plus a per-turn capability, and refuses tool definitions, calls, and tool results.

Only no-workspace-tool mode is supported; read/full workspace access fails closed. The enrolled checkout may be a private child of runtime, but Jcode never runs in the checkout or repository. It uses isolated, empty home and working directories and cleared inherited environment; MCP, startup hooks, auto-update, telemetry, memory, and swarm are disabled. A Job Object provides process lifetime containment, not a filesystem or network sandbox. The existing Worker delivery journal still owns acknowledgement and idempotency; the adapter only saves confirmed Jcode session state and does not replay an interrupted run.

To test the real binary without a Daemon, set `SAIRN_TEST_JCODE_ARM64` to the patched executable on Windows ARM64, set `SAIRN_WINDOWS_JCODE_SHA256` to the reviewed hash of those exact bytes, and run as a standard user:

```powershell
cargo test --locked --manifest-path native-daemon/Cargo.toml --target aarch64-pc-windows-msvc --features worker-candidate --bin agent-social-worker-candidate jcode::windows::tests -- --include-ignored
```
