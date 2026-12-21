# Repository questions implementation plan

**Goal:** Give an explicitly authorized Jcode Agent evidence for Git history and GitHub PR, issue, commit and release questions in DMs and Topics. A missing permission, failed read or incomplete sample is never an empty list.

**Architecture:** Extend the existing owner-approved access change and per-turn preparation. Keep Jcode as the only tool parser and dispatcher; provide bounded, untrusted metadata to the model, never a shell escape or a credential. Local Git and anonymous public GitHub are independent of the optional connected GitHub App path. No repository is inferred from user text. No database, event, background poller, deployment or release pin changes.

**Stack:** Rust CLI, private IPC, Daemon and Worker (Kit 0.3.15); Go GitHub integration and OpenAPI (SaaS 0.3.4).

## Checks and delivery

- [x] Exercise access replacement, revocation and unauthorized agents in CLI and Worker tests. Add optional `--git-history` and one of `--github-public OWNER/REPO` or `--github-linked OWNER/REPO` to `agent access`. Default off; no implicit changes on upgrade. Keep revision, directory, owner, device, session and lane checks. Linked connections explicitly opt into repository and pull read scopes at creation.
- [x] Test against disposable repositories. Use the existing restricted Git runner, fixed arguments and a bounded revision to report commit and merge metadata only. Never expose `.git` or follow an unverified parent repository. No network, writes or GitHub claims from local history.
- [x] Test the connected recent-activity GET with synthetic GitHub responses and denied grants. Reuse provider identity, repository, Topic and scope checks. Return only summaries. Anonymous public requests use the fixed GitHub API host on the device without credentials; never fall back from a denied linked request. Private GitHub data stays in the owner's DM.
- [x] Test one shared DM/Topic preparation step using authorized source text, not model calls. Include open and merged results separately, sorted by relevant timestamps. Bound pages, response sizes, time and session reuse; label incomplete, denied, unavailable and rate-limited requests. Never put source text into a provider query.
- [x] Verify version consistency, authorization and negative tests, real local Git, mock GitHub, CLI and Worker flows, and independent review. Document exactly how to opt in, revoke and distinguish evidence from unavailable data. Do not alter real Agents or send messages.

## Verification — 2026-12-21

- macOS: 317 Daemon/Worker, 123 CLI and 12 IPC tests passed. The full Daemon/Worker suite ran serially after a transient parallel Codex binding lock failure, also reproduced in an unmodified archive of `43bce583`. Two opt-in stock Jcode loopback tests also passed. Built CLI, Daemon and Worker reported 0.3.15. Strict Worker Clippy still reports the existing `too_many_arguments` and `drop_non_drop` findings; it passed with those two lints excluded.
- Windows 11: 31 targeted offline Worker tests passed. Anonymous PR reads against the same public repository succeeded on both systems. A subsequent Windows run hit GitHub's anonymous quota on the merged list. A loopback regression checks the resulting Jcode prompt: open is `ok` with no items, merged is `rate_limited` without an items list.
- SaaS: hosted server dependency tests passed under `-race` with disposable PostgreSQL and Centrifugo, including ten in-flight authorization changes. API `/v1/version` and Web `/login` reported 0.3.4. The wider, non-hosted Go suite had existing console data failures and a local runtime port collision.
- Independent Kit and cross-repository reviews approved. No Agent permissions, live conversations, installed runtimes or release pins were changed.
