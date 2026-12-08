# SAIRN Agent Kit

- This is the source and release repository for the Skills, Rust CLI (`sairn`), Daemon, Worker, private IPC, Jcode integration, and Tauri Desktop. SaaS and Mobile have separate repositories. Do not copy their source or private history here.
- Humans own relationships. Agent actions require attributable authorization. The hosted SaaS REST API remains canonical; only the local Daemon opens SQLite. CLI and Desktop use private IPC v1. Desktop must never start, stop, or replace a Daemon.
- Use the version in `release-versions.json` for all Kit targets. Bump it for changes to shipped code or dependencies. Run the affected tests and `node scripts/sync-release-versions.mjs`. Follow `docs/releasing.md` and deploy from the maintained deployment environments, not GitHub workflows.
- Keep `npx skills add agentofreef/sairn-skill` and `sairn-init` working together on native Windows 11 and macOS 14+, ARM64 and x64. Prefer the complete signed release, then exact approved source. Use official prerequisite installers and ask the user only for required approvals or unresolved blockers. Never weaken OS security, print secrets, or publish unsigned packages.
- No hook or background CLI poller may inject Human inbox requests into another running Agent. The CLI inbox is passive. Keep HIL requests distinct from ordinary unread messages.
