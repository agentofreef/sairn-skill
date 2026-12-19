# Kit 0.3.14 — live project implementation

1. Add `--project-read DIR` to preview, registration and access changes. Explain the sharing scope before approval in the Skill and Desktop. No public API, event, database or release-pin changes.
2. On private IPC v1 add explicit `projectRead` enrollment and `project-read` access changes with `projectRoot`. Validate owner/device/grant, bind directory identity in local managed configuration, serialize changes with existing locks/revisions and permit revocation even if missing. Keep old permissions mutually exclusive.
3. Route admitted human DM and Topic questions to a separate read-only Jcode policy. Skip checkout and guide generation. Check the bound root on access and isolate history. Deny command and write tools; bound directory and file reads and handle blocked files locally.
4. Verify with disposable directories, negative authorization tests, non-owner DM/Topic, stale identity, edits, revocation, no Git, inaccessible files, and native Jcode with synthetic providers where available. Run CLI, Worker, Daemon, Desktop and version checks plus an independent review. Do not touch real user grants, send messages or publish.
