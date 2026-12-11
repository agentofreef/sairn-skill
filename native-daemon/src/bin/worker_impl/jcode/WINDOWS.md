# Windows Jcode

The ARM64 and x64 Workers use the absolute Jcode executable path authorized by the local operator. Setup checks the held file's Windows executable headers without running it and saves its on-disk path. On ordinary case-insensitive NTFS, enrolling `JCODE.EXE` or `jcode.exe` therefore records the same path. The Worker does not pin its version or hash; installer verification is separate. Select a trusted executable and installation directory, including any DLLs beside the executable. Untrusted users must not be able to replace them. A file can pass setup and still fail a turn if Windows cannot start it or it does not speak the Jcode protocol.

The launch is `run --json -- sairn-prompt-ref-<uuid>` with stdin connected to `NUL`. Stock Jcode sees an opaque, per-prompt reference, not the Topic or DM text or the provider credential. The Worker substitutes the authorized text only inside its private model relay; it does not require `--stdin` or accept a raw prompt on argv. Production uses HTTPS for the SaaS and model provider; HTTP loopback is for an explicitly isolated fixture.

Run as a non-elevated user. Place the selected `.exe` and `auth.env` outside the repository, managed checkout, and Worker runtime. Use local NTFS with an owner-only provider directory and file, and no reparse points along the paths. The Worker runs the selected executable in place; it holds the single-link image against writes and replacement, its ancestors against rename, and any existing `Zone.Identifier` against modification through process exit. It never copies the executable into scratch or rewrites its download mark. Example for the loopback fixture only:

```dotenv
OPENAI_TOKEN=fixture-only
OPENAI_BASE_URL=http://127.0.0.1:<port>/v1
JCODE_MODEL=fixture-model
```

The loopback fixture handles `POST /v1/chat/completions` with `Authorization: Bearer fixture-only`. Return `text/event-stream`, one streamed text choice at index `0` finishing with `stop`, and `data: [DONE]`. The Worker supplies that synthetic bearer; Jcode itself receives no auth and connects only to the Worker model relay for this profile. The relay requires the exact Jcode process and TCP connection tuple plus a per-turn capability, and refuses tool definitions, calls, and tool results.

Only no-workspace-tool mode is supported; read/full workspace access fails closed. The enrolled checkout may be a private child of runtime, but Jcode never runs in the checkout or repository. It uses isolated, empty home and working directories and cleared inherited environment; MCP, startup hooks, auto-update, telemetry, memory, and swarm are disabled. A Job Object provides process lifetime containment, not a filesystem or network sandbox. The existing Worker delivery journal still owns acknowledgement and idempotency; the adapter only saves confirmed Jcode session state and does not replay an interrupted run.

To test real fresh and resumed turns without a Daemon, set `SAIRN_TEST_JCODE_WINDOWS` to the absolute path to a trusted stock Jcode executable and run as a standard user on Windows. Omit `--include-ignored` to run only the tests that need no Jcode installation.

```powershell
cargo test --locked --manifest-path native-daemon/Cargo.toml --features worker-candidate --bin agent-social-worker-candidate jcode::windows::tests -- --include-ignored
```
