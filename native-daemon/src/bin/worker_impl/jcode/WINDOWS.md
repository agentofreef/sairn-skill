# Windows Jcode

Kit 0.3.13+ uses the same native Jcode tool loop for every Windows workspace, including projects, folder snapshots and standalone workspaces. Jcode owns the tool definitions, parsing and assembly of streamed arguments, dispatch, execution, tool results, and follow-up model requests. The Worker does not inject a second set of tools or generate corrective prompts. It enforces authorization, isolates the tools, relays model traffic, audits the turn and handles delivery. The separate **Test tool calling** action in Desktop is a synthetic Daemon test, not the Agent execution path.

The ARM64 and x64 builds use the `jcode.exe` configured for the Agent, not a fork or a version embedded in the Worker. Use a trusted build supporting `JCODE_EXEC_WORKER`, `JCODE_EXEC_WORKDIR` and `server exec-worker` (tested with upstream 1.5.0). There is no Jcode network server or debug listener. Production requires HTTPS for the SaaS and model provider. The following HTTP configuration is only for an explicitly isolated loopback fixture.

Run as a non-elevated user. Place `jcode.exe` and `auth.env` outside the repository, managed checkout, and Worker runtime. Use local NTFS with an owner-only provider directory and file, and no reparse points along the paths. Example for the loopback fixture only:

```dotenv
OPENAI_TOKEN=fixture-only
OPENAI_BASE_URL=http://127.0.0.1:<port>/v1
JCODE_MODEL=fixture-model
```

The loopback fixture handles `POST /v1/chat/completions` with `Authorization: Bearer fixture-only`. Return `text/event-stream`, one streamed choice at index `0` and `data: [DONE]`. Finish with `tool_calls` for nonempty calls and `stop` for an answer. The Worker supplies the bearer; Jcode receives no provider credential. The relay requires the exact Jcode process and TCP connection tuple plus a per-turn capability. It checks the requested tool set, privacy and transport integrity, then passes the complete stream to Jcode without rewriting the tool calls.

## Authorization and isolation

For worktrees, only the owner's requests in a private DM or the bound Topic qualify. `workspace-read` allows `agentgrep`, `read` and `bash`; `workspace-full` also allows `write`. Other senders and legacy `read-only` bindings get no worktree tools. Change access with `sairn agent access` after verifying the binding. Neither upgrading nor resuming changes a grant. A change of grant or a transition from the old Windows tool loop starts a fresh model session.

Kit 0.3.14+ adds a mutually exclusive `--project-read DIR` grant. After explicit owner approval, admitted human questions in DMs and all authorized Topics, including questions from other people, can trigger live reads. Requests from other Agents cannot. The Worker rechecks the local NTFS directory identity for each operation. Only native `agentgrep` in `find` mode and `read` are allowed; no commands, writes, guide generation or checkout. Contents may reach the model provider and other people in replies. Keep secrets out of the directory. A blocked file returns an incomplete result so Jcode can continue with other files. Never disable OS protections or assume a blocked file is absent.

With [separate repository grants](../../../../../native-cli/README.md#repository-questions) in Kit 0.3.15+, the Worker can prepare bounded Git history and GitHub summaries for a verified human question before invoking Jcode. These are untrusted prompt data, not new model tools. This does not expose `.git`, credentials or network access to `bash` or change Jcode's tool dispatch.

Before each workspace turn, the Worker checks that the same locked Jcode image routes every permitted tool to its execution worker. This uses a separate disposable profile, a one-shot synthetic model response and a sandboxed fixture read, not the real provider, prompt or workspace. If routing or isolation cannot be verified, the turn stops. There is no fallback to the old parser or to unrestricted host tools.

The controller runs `run --json -- <reference>` with stdin closed, an opaque prompt reference, an isolated profile and working directory, and a cleared inherited environment. It never runs in the checkout. Its Job Object controls lifetime; it is not a filesystem sandbox. Jcode starts the configured execution worker via `sh -c`. The `sh.exe` in the private launch directory is a locked copy of the SAIRN Worker that accepts only the fixed bridge invocation in this path, not a shell interpreter. It forwards Jcode's execution frames over a private named pipe authenticated by server PID, client job membership and a random nonce.

The Worker checks grants, session and call IDs, the working directory, and a limit of 12 calls per turn. Each admitted operation runs the same Jcode image in `server exec-worker` mode in a fresh AppContainer with no network capabilities, no inherited Human login, a system-only PATH and a 30-second job limit. A temporary local device alias points only to the disposable Jcode home so its path checks need no access to the user's home or parent directories. Background work is not supported. Request frames are limited to 512 KiB and results to 1 MiB.

- In both modes, `agentgrep` with explicit `mode: find` and path `.` lists names using metadata only (4,096 entries per search). Other `agentgrep` modes and `bash` are available only on worktrees and see a filtered disposable copy (4,096 entries, 32 MiB). Jcode's Windows `bash` uses `cmd.exe` syntax. All command changes are discarded, even with full access.
- `read` and `write` stage a single relative UTF-8 file (128 KiB). Only a successful, verified native `write` may persist to the Agent's checkout. Use a separate `write` to save a command result. Missing arguments do not grant file access; Jcode can return a tool error and continue the conversation.
- On a worktree, Windows can block a source file because of permissions, a lock or security software. If that prevents a `read` or preparation of a disposable copy, the Worker returns an incomplete tool result without running that tool. Even a command unrelated to the blocked file can require the copy. Jcode can still list names with `agentgrep` in `find` mode and read other files in the same turn. Report any gaps. Do not retry the blocked operation or disable protection.
- In Kit 0.3.17 and later a single-file operation checks the handle's attributes and size before requesting access to the contents. Over-limit files are not staged. Jcode receives an incomplete result and can still read other files. This limit does not apply to worktree commands that need the separate 32 MiB copy. Read-only access cannot prevent endpoint protection from quarantining files. Do not disable it or restore blocked content for a test.
- Paths exclude Git metadata, common credential and startup files, hard links and reparse points. Keep secrets out of workspaces: filtering cannot identify every secret.

## Confirmation and retries

The delivery journal owns acknowledgement and idempotency. The adapter checks the exact prompt reference, paired native tool IDs and results, completed delivery to Jcode, and the final reply before saving the session. An interrupted run is not replayed. If a later operation fails, earlier writes may already have persisted.

The Worker checks the default owner of a disposable file in the private sessions directory before launching Jcode. An elevated shell can give new files an Administrators owner, which cannot pass session confirmation. Use the signed-in user's normal session; do not relax the ACL or change an existing session file. The final snapshot and journal still have to pass the private-file and exact-turn checks.

Only a connection failure known to precede the initial request can trigger a single new connection attempt, and only before any tool starts. The Worker does not resend a request after an HTTP status, an incomplete response, a timeout or a tool invocation. Once the model has responded, a later connection failure is not safe to retry even when the tool count is zero. See [reply diagnostics](../../../../../desktop-tauri/README.md#reply-diagnostics) for the distinction between execution and delivery.

## Offline verification

To test the real binary without a Daemon, set `SAIRN_TEST_JCODE_WINDOWS` to the absolute path of an official Jcode executable. Run as a standard Windows user with the matching native Rust toolchain. The loopback suite uses a synthetic project and a simulated provider. It covers a Chinese project guide and cold follow-up, fragmented arguments, recovery from a locked file during copy and direct read, read/write permissions, disposable commands, revocation and interruption. Do not use a live provider or a real project.

```powershell
cargo build --locked --manifest-path native-daemon/Cargo.toml --features worker-candidate --bin agent-social-worker-candidate
$env:SAIRN_TEST_WORKER_WINDOWS = (Resolve-Path native-daemon/target/debug/agent-social-worker-candidate.exe).Path
cargo test --locked --manifest-path native-daemon/Cargo.toml --features worker-candidate --bin agent-social-worker-candidate jcode::windows -- --include-ignored --test-threads=1
cargo test --locked --manifest-path local-ipc/Cargo.toml --lib windows::sandbox
```

To verify registration recovery on Windows without starting a second Daemon, use a local Worker candidate and Git for Windows. This test runs the Daemon registration handler against a loopback API, injects a 502 after device binding, and checks that a deliberate retry uses the saved grant. All sessions, files and the test database are temporary.

```powershell
cargo build --locked --manifest-path native-daemon/Cargo.toml --features worker-candidate --bin agent-social-worker-candidate
$env:SAIRN_TEST_WORKER_WINDOWS = (Resolve-Path native-daemon/target/debug/agent-social-worker-candidate.exe).Path
cargo test --locked --manifest-path native-daemon/Cargo.toml --features worker-candidate --bin agent-social-runtime -- --ignored windows_registration_recovers
```
