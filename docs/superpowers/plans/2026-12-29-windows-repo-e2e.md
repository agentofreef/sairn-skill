# Windows repository conversations implementation plan

> **For agentic workers:** Use superpowers:subagent-driven-development or superpowers:executing-plans, with a separate review of the results.

**Goal:** Repeat the three real user questions on Windows without asking a user to upgrade, set up another Agent, seed PRs, interpret logs or retry a message.

**Architecture:** Keep a maintainer-only runner in scripts/windows-repo-e2e. Exercise the installed Windows Kit through the Human CLI, private Daemon, normal business services and managed native Jcode Worker. Independently check delivery, repository facts and browser rendering. A partial result must not become a release pass. No change to shipped code, API, events, schema, existing grants, release pins or publication.

**Tech Stack:** Node built-ins and node:test, native Windows 11, installed sairn, optional external Playwright for the browser lane.

**Spec:** Windows repository experiment of 2026-12-25, R1–R8 and W1. Start with a repeatable read-only R1–R3 vertical slice. A true worktree run, failure injection and public upgrade remain distinct from a live-folder run.

## Steps

- [x] Test false positives first: stale or duplicate messages, failed model replies, cross-user/Agent/Topic attribution, wrong PR state or changing provider results, ambiguous writes and absent gateway cap confirmation.
- [x] Add a bounded public GitHub oracle, checking repository ID, open and actual merge order and canonical links separately. Never execute repository files or trust a generated answer as the oracle.
- [x] Add Windows preflight and a single-run ledger. Require explicit account, repository, test identity and spending scope; disallow unconfirmed repeats. Confirm actual version, binding and grants. Only a fresh test Topic and Agent may be written or removed.
- [x] Send the three unchanged questions in an owner DM and primary private Topic. Check live history and exact source, quote, actor, conversation, request completion, duplicates and failure replies. Add independent browser checks; missing checks stay unverified.
- [x] Write bounded, redacted receipts and a first-failure report. Run offline tests on host and native Windows; exercise approved live checks separately. Document operation, cleanup, limitations and obtain independent review.

## Non-billable verification

See the [operator guide](../../../scripts/windows-repo-e2e/README.md). The Windows 11 ARM64 rehearsal used the installed 0.3.16 CLI and Daemon, a new private Topic, an independent Agent, a read-only live checkout and an empty DM. A separate readback confirmed revocation, removal from local bindings, Topic soft-deletion and absence from recent DMs. No messages were sent in the rehearsal. The native lock-file and follow-up tests used real Jcode with a simulated provider. Neither is a paid conversation receipt.

## Separate real-model experiment

An isolated Windows ARM64 QA Worker built from the same source reserved each attempted model request before sending, including retries. The installed CLI, a private copy of the installed Daemon, stock Jcode and a real HTTPS provider delivered three answers per lane, 14 of 36 reservations used. Endpoint protection quarantined an original file during the first DM, so the remaining five questions used only three authorized documentation files from the same commit. This is not full-source acceptance. Six distinct replies were observed, but the strict content checks did not pass. Public PR verification was rate limited, and neither merged list was established. The original service was restored and the test Agent was revoked. No public update, x64, real browser session, PR write or release was attempted.
