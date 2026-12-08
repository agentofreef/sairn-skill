# macOS setup

Use a native shell on macOS 14 or newer, as the signed-in user. Do not run as root or under Rosetta. When asked to initialize SAIRN, run this command from the installed `sairn-init` Skill directory:

```sh
/bin/bash ./scripts/install-macos.sh --yes --add-to-path
```

The helper installs CLI and Jcode in `~/.local/bin`, uses `~/Library/Application Support/agent-social/runtime` for the Daemon and Worker, and opens `~/Applications/SAIRN.app`. The `--add-to-path` option approves adding the bin directory to the user's login shell profile if needed. Do not modify another shell profile by guessing. Already-open shells may need a refreshed `PATH`.

The helper verifies the pinned stable Runtime archive and notarized Desktop ZIP before installing anything. If this path fails, it fetches and checks out the exact reviewed source commit, then bootstraps pinned official Rust and Node build tools in a private staging directory if needed. If Apple Command Line Tools are unavailable, the helper opens Apple's installer. Wait for the required OS approval and for the tools to become available, then rerun the same setup yourself. Do not remove quarantine or change OS policy.

Report success only after the helper verifies both commands, the Worker, the running Daemon and unchanged IPC identity through Desktop launch. Reuse only exact matching installs. If there is a collision or interrupted installation, report which components completed; do not remove or restart anything to get a clean result.
