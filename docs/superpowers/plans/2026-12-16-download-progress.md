# Download progress for Agent Kit

**Scope.** Extend the unreleased Windows reply fixes with progress in both end-user updaters and `sairn update`. Keep the current release pin and installation receipts intact. No new user authorization, hosted APIs, stored state, dependencies, or provider requests. No background downloads.

1. Test helpers with simulated transfers, including a partial download, a bad digest on R2, fallback to GitHub and a reused Jcode. Source names must come from the allowed locations, not from redirects or raw errors. Keep current transport constraints and SHA-256 checks. Render a bar to stderr in a terminal, concise lines otherwise.
2. For a CLI caller, emit one private stderr line per change: `SAIRN_UPDATE download=Runtime source=R2 progress=0`. Components: `Runtime`, `Desktop`, `Jcode`; sources: `R2`, `GitHub`; progress: whole 0–99 from the actual downloaded bytes against the pin, `100` only after verification, or `failed` for an unsuccessful attempt. Start the next location at zero. Do not put URLs or paths in this channel.
3. Test Rust parsing with malformed lines and render changes on both platforms, preserving the existing stage heartbeats and clean `--json`/`--check` behavior. Document direct helper and CLI behavior including older CLIs.
4. Run installer, CLI and version checks; smoke-test a native Windows build. Keep the official release and the local candidate separate until the candidate is published and pinned. Do not resend messages or change permissions.

## Verification — 2026-12-16

- macOS ARM64: 212 Node tests, 61 installer tests and 115 CLI tests passed. Windows 11 ARM64, non-elevated desktop session: 172 Node tests and 35 CLI tests passed. These platform suites overlap. Tests cover fallback, partial files, bad digests, timeouts, broken progress pipes, redirected output and clean JSON. The Windows fixture maps the simulated LocalAppData root as well as its children into a temporary directory.
- Both helpers downloaded and verified the public 0.3.9 Desktop package from R2 and GitHub in temporary staging directories. Windows also downloaded the Runtime from R2 and reused Jcode. A simulated R2 process timeout for Desktop restarted the bar at zero and the real GitHub transfer reached 100% after verification. No installer ran.
- The local CLI, Daemon, Worker and Desktop report 0.3.11 on both platforms. The macOS app is build 104. The Windows Runtime ZIP was extracted and compared with the three build outputs; the Desktop NSIS package was copied and hash-checked independently. These are local builds, not release acceptance. The official pin and the running Windows suite remain at 0.3.9.
- Version synchronization, 19 historical Skill snapshots, CLI formatting and diff whitespace checks passed. No published files, installation receipts or Agent settings were changed. No production messages were replayed.
