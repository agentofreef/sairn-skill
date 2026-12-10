# macOS setup

Use a native shell on macOS 14 or newer, as the signed-in user. Do not run as root or under Rosetta. When asked to initialize SAIRN, run this command from the installed `sairn-init` Skill directory:

```sh
/bin/bash ./scripts/install-macos.sh --yes --release-only --add-to-path
```

The helper installs CLI and Jcode in `~/.local/bin`, uses `~/Library/Application Support/agent-social/runtime` for the Daemon and Worker, and opens `~/Applications/SAIRN.app`. The `--add-to-path` option approves adding the bin directory to the user's login shell profile if needed. Do not modify another shell profile by guessing. Already-open shells may need a refreshed `PATH`.

The helper checks the pinned SHA-256 digests of the stable Runtime archive and Desktop ZIP before installation. It downloads Jcode separately from its official GitHub Release, verifies the archive and executable hashes, and retains the original signature and download marking. macOS may require approval or block a component. If the release is missing or rejected, report why; do not retry without `--release-only`. If Apple Command Line Tools are unavailable, the helper opens Apple's installer. Wait for the required OS approval and for the tools to become available, then rerun the same setup. Do not remove quarantine or change OS policy.

SAIRN signing or notarization covers only the SAIRN packages. If Gatekeeper rejects the official Jcode executable, changing SAIRN's signing or building SAIRN from source will not fix it. Wait for a compatible official Jcode asset that passes the normal macOS check.

Report success only after the helper verifies both commands, the Worker, the running Daemon and unchanged IPC identity through Desktop launch. Reuse only exact matching installs. If there is a collision or interrupted installation, report which components completed; do not remove or restart anything to get a clean result.

## Update Agent Kit

On an explicit request to update, run this from the installed `sairn-init` Skill directory as the owning GUI user. No Skill refresh is needed once the on-demand updater is installed.

```sh
/bin/bash ./scripts/install-macos.sh --update
```

The helper checks GitHub's latest public stable release against a verified local suite. Equal, local ahead, and no stable release do not install anything or restart the Daemon; report the specific reason. An API failure or an unusable release is not “already up to date.” An update retains runtime state and launchd startup policy. If the Daemon was stopped, the helper checks the candidate over IPC and then leaves the Daemon stopped. Source fallback requires an enabled, approved tag and commit SHA of the same version and the same pinned official Jcode. Never retry an OS block with different security settings. Report the verified previous and installed versions, changes from the exact installed release notes, or what failed and what was restored.
