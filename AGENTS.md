# SAIRN Agent Kit

- This is the source and release repository for the Skills, Rust CLI (`sairn`), Daemon, Worker, private IPC, Jcode integration, and Tauri Desktop. SaaS and Mobile have separate repositories. Do not copy their source or private history here.
- Humans own relationships. Agent actions require attributable authorization. The hosted SaaS REST API remains canonical; only the local Daemon opens SQLite. CLI and Desktop use private IPC v1. Desktop must never start, stop, or replace a Daemon.
- Use the version in `release-versions.json` for all Kit targets. Bump it for changes to shipped code or dependencies. Run the affected tests and `node scripts/sync-release-versions.mjs`. Follow `docs/releasing.md`: build, upload, and publish every release manually from the maintained deployment environments. Never use GitHub Actions for release builds or publication.
- Keep `npx skills add agentofreef/sairn-skill` and `sairn-init` working together on native Windows 11 and macOS 14+, ARM64 and x64. Both install only the Skill's release pin: the SAIRN release site first, then the GitHub release download, each checked against the pinned size and SHA-256; Jcode is a dependency: an installed Jcode that runs is used whatever its build (the Worker no longer pins one), and only when there is none is the pinned official release installed the same way from the site's copy. Keep setup lightweight; do not add checks that repeat the pinned digests or guard against threats a personal machine does not have. macOS enforces a configured signer pin and adds no download marking. Use official prerequisite installers and ask the user only for required approvals or unresolved blockers. Never weaken OS security or print secrets.
- No hook or background CLI poller may inject Human inbox requests into another running Agent. The CLI inbox is passive. Keep HIL requests distinct from ordinary unread messages.

## Release flow

Releases are built and published by hand, in this order (details in `docs/releasing.md`):

1. **Version.** On a release branch, bump `release-versions.json` and run `node scripts/sync-release-versions.mjs --write`.
2. **Build locally.** Build the macOS packages on a Mac with `scripts/build-macos.sh` and the Windows packages on native Windows 11 with `scripts\build-windows.ps1`, each for arm64 and x64.
3. **Upload to R2.** Run `deploy/release-worker/publish.sh <version> <dir>` from the agent-social checkout. It writes `release/<version>/` on the SAIRN release site, checks every public URL, then updates `release/latest/`.
4. **Publish on GitHub.** Tag the build commit `runtime-v<version>` and `source-v<version>`, and publish the GitHub Release `runtime-v<version>` with every asset. It is the fallback download.
5. **Write the pin.** On the release branch, run `node scripts/write-release-pin.mjs <version> <dir>` and commit `skills/sairn-init/scripts/release-pin.json`. The script refuses unless R2 and GitHub serve every package byte for byte.
6. **Accept on the VMs.** Push the branch and install the Skills from it with `npx skills add https://github.com/agentofreef/sairn-skill/tree/<branch>` (the branch name must not contain `/`). Then run setup and `--update`. On Windows, quit SAIRN Desktop from the tray first.
7. **Merge to `main`.** After an independent review, fast-forward `main` so the tagged build commit stays on it. This is the release: `sairn-init update` refreshes the Skills from `main`, reads the new pin, and downloads from R2, falling back to GitHub.

Never merge a pin to `main` before its packages are on both R2 and GitHub. Never replace a published file; fix a bad release with a new version.
