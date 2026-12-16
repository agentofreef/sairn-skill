# macOS setup

Use a native shell on macOS 14 or newer, as the signed-in user. Do not run as root or under Rosetta. When asked to initialize SAIRN, run this command from the installed `sairn-init` Skill directory:

```sh
/bin/bash ./scripts/install-macos.sh --yes --release-only --add-to-path
```

The helper installs the CLI in `~/.local/bin` (and the official Jcode there only when no Jcode is installed), uses `~/Library/Application Support/agent-social/runtime` for the Daemon and Worker, and opens `~/Applications/SAIRN.app`. The `--add-to-path` option approves adding the bin directory to the user's login shell profile if needed. Do not modify another shell profile by guessing. Already-open shells may need a refreshed `PATH`.

The helper installs the version in the Skill's [release pin](runtime-releases.md). It downloads the Runtime archive and Desktop ZIP from SAIRN's release site, then from GitHub's release download, and checks the pinned size and SHA-256 before installation. Jcode is a dependency: if the login shell finds a `jcode` that runs (or `~/.local/bin/jcode` runs), it is used as it is, whatever its build. Only when there is none does the helper install the pinned official Jcode in `~/.local/bin`, from the release site's copy, then Jcode's GitHub release, checking the archive and executable hashes. The helper checks code signatures and adds no download marking, so SAIRN's files raise no Gatekeeper prompt. If the release is missing or rejected, report why; do not retry without `--release-only`. If Apple Command Line Tools are unavailable, the helper opens Apple's installer. Wait for the required OS approval and for the tools to become available, then rerun the same setup. Do not remove quarantine from files the person downloaded or change OS policy.

Report success only after the helper verifies both commands, the Worker, the running Daemon and unchanged IPC identity through Desktop launch. Reuse only exact matching installs. If there is a collision or interrupted installation, report which components completed; do not remove or restart anything to get a clean result.

## Update Agent Kit

For a person watching a download, `sairn update` in text mode and the macOS helper show the package, source (`R2` then `GitHub` on fallback) and progress on stderr. The bar restarts for each source. `100%` confirms the package checksum, not activation. The CLI display requires Kit 0.3.11+; `--json` keeps a single result without progress.

Use `sairn update --json` as the owning GUI user, or `sairn update --check --json` for a read-only version check. Only when the installed CLI predates `update` and the Human explicitly asks to upgrade, run the following once from the installed `sairn-init` Skill directory. The helper refreshes the installed SAIRN Skills itself; do not refresh them beforehand.

```sh
/bin/bash ./scripts/install-macos.sh --update
```

The helper compares the refreshed pin with a verified local suite and prints `UpdateCheck` and `SkillRefresh`, as described in the Skill. Equal and ahead-of-pin versions do not install anything or restart the Daemon. Any Jcode that runs is kept. When the current release has no working Jcode, the helper installs the pinned official Jcode alone (`repaired`). `Status: skill-refresh-failed` means the refresh failed, timed out or left a pin older than `main`'s; report it with the printed command and stop. An unusable package is not “already up to date.” An update keeps runtime state and launchd startup policy. If the Daemon was stopped, the helper checks the candidate over IPC and then leaves the Daemon stopped. The update needs an existing SAIRN installation; on a new Mac, use setup above. Never retry an OS block with different security settings. Report the verified previous and installed versions, changes from the exact installed release notes, or what failed and what was restored.
