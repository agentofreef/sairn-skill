# Windows Jcode

The `native-worker` ARM64 and x64 builds run the `jcode.exe` the Agent was created with, whatever Jcode build it is; SAIRN does not pin one. They start it with stdin closed and pass the prompt only as an opaque reference argument (`run --json -- <reference>`). There is no Jcode server or debug listener. Production uses HTTPS for the SaaS and model provider; HTTP loopback is for an explicitly isolated fixture.

Run as a non-elevated user. Place `jcode.exe` and `auth.env` outside the repository, managed checkout, and Worker runtime. Use local NTFS with an owner-only provider directory and file, and no reparse points along the paths. Example for the loopback fixture only:

```dotenv
OPENAI_TOKEN=fixture-only
OPENAI_BASE_URL=http://127.0.0.1:<port>/v1
JCODE_MODEL=fixture-model
```

The loopback fixture handles `POST /v1/chat/completions` with `Authorization: Bearer fixture-only`. Return `text/event-stream`, one streamed choice at index `0` and `data: [DONE]`. The Worker supplies that synthetic bearer; Jcode itself receives no auth and connects only to the Worker model relay for this profile. The relay requires the exact Jcode process and TCP connection tuple plus a per-turn capability. The Jcode-facing request and final `stop` reply remain text only. Only the Worker adds tools on the provider-facing side.

Kit 0.3.12+ requests one call at a time but accepts batches of `list_files` and `read_file` if the provider returns them. The Worker assembles fragments by index, accepts repeated matching IDs and names, and validates the complete stream, call identities, schemas and grants before dispatch. It checks every batch path before the first read and rechecks at use. Reads run in index order and each result carries its call ID. A batch containing a command or write is rejected before any member runs. The limit is 12 calls per exchange, not 12 batches, and 256 KiB of combined argument fragments per response. An empty `tool_calls` array in an otherwise valid final answer is removed before the text-only check.

Kit 0.3.5+ offers `list_files`, `read_file` and `run_cli` for `workspace-read`, adding `write_file` and command output persistence for `workspace-full`. Only the owner's requests in a private DM or the bound Topic qualify. Other senders and legacy `read-only` bindings get no tools. Change access with `sairn agent access` after verifying the binding. Neither upgrading nor resuming changes a grant. Access changes start a new model session.

`run_cli` launches `cmd.exe` in a new AppContainer with no network capabilities, a system-only PATH and a disposable copy of the selected directory (4,096 entries, 32 MiB). It does not inherit a Human login. Use `list_files` to enumerate the workspace: `dir` can return access denied inside the sandbox. Jobs limit lifetime to 30 seconds and output to 64 KiB. On exit zero, a read/write request may name one UTF-8 output file to save to that directory; all other disposable edits are discarded. File reads and writes are limited to 128 KiB each. Paths are relative and exclude Git metadata, common credential filenames and links. Keep secrets out of workspaces: filename and known-token filtering cannot identify every secret.

Jcode never runs in the checkout or repository. It uses empty home and working directories and a cleared inherited environment; MCP, startup hooks, auto-update, telemetry, memory, and swarm are disabled. Its Job Object provides process lifetime containment, not a filesystem or network sandbox. The existing Worker delivery journal still owns acknowledgement and idempotency; the adapter saves only confirmed Jcode session state and does not replay an interrupted run.

The Worker checks the default owner of a disposable file in the private sessions directory before launching Jcode. An elevated shell can give new files an Administrators owner, which cannot pass session confirmation. Use the signed-in user's normal session; do not relax the ACL or change an existing session file. The final snapshot and journal still have to pass the private-file and exact-turn checks.

Only a connection failure known to precede the initial request can trigger a single new connection attempt, and only before any tool starts. The Worker does not resend a request after an HTTP status, an incomplete response, a timeout or a tool invocation. Once the model has responded, a later connection failure is not safe to retry even when the tool count is zero. See [reply diagnostics](../../../../../desktop-tauri/README.md#reply-diagnostics) for the distinction between execution and delivery.

On `workspace-read` only, if no command has run and a single `list_files` or `read_file` call has valid JSON but the wrong argument schema, the Worker can send one new follow-up with fixed guidance. It keeps prior results, omits the rejected call and permits only new reads or an answer thereafter. It does not replay the delivery, Jcode session or earlier tools. A malformed stream, ambiguous call identity, denied operation or second schema failure stops the exchange.

To test the real binary without a Daemon, set `SAIRN_TEST_JCODE_WINDOWS` to an official Jcode executable on Windows ARM64 and run as a standard user. The loopback suite uses a synthetic project and a simulated provider. It covers a Chinese project guide, repeated metadata and interleaved reads, single correction and refusal, an interrupted response after a tool, and session recovery. A separate standard-user test denies listing on a temporary directory to verify batch access checks:

```powershell
cargo test --locked --manifest-path native-daemon/Cargo.toml --target aarch64-pc-windows-msvc --features worker-candidate --bin agent-social-worker-candidate jcode::windows::tests -- --include-ignored
```

To verify registration recovery on Windows without starting a second Daemon, use a local Worker candidate and Git for Windows. This test runs the Daemon registration handler against a loopback API, injects a 502 after device binding, and checks that a deliberate retry uses the saved grant. All sessions, files and the test database are temporary.

```powershell
cargo build --locked --manifest-path native-daemon/Cargo.toml --features worker-candidate --bin agent-social-worker-candidate
$env:SAIRN_TEST_WORKER_WINDOWS = (Resolve-Path native-daemon/target/debug/agent-social-worker-candidate.exe).Path
cargo test --locked --manifest-path native-daemon/Cargo.toml --features worker-candidate --bin agent-social-runtime -- --ignored windows_registration_recovers
```
