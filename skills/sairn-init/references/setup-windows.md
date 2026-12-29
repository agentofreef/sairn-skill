# Windows setup

Use native Windows 11 ARM64 or x64 as the signed-in, non-elevated user on local NTFS. Use that user's desktop session, not SSH, WSL, an emulated shell, or **Run as different user**. Setup runs in that desktop session because it installs and opens Desktop.

## Install the Skills

Use `npx.cmd skills add agentofreef/sairn-skill` in PowerShell or `npx skills add agentofreef/sairn-skill` in Command Prompt. This step installs the Skills only. It needs native Node.js LTS (22.20 or newer) and Git on `PATH` before the Skill can act. An agent asked to install the Skills should try the official installers itself if a prerequisite is missing or below the minimum version:

```powershell
winget install --id OpenJS.NodeJS.LTS --exact --source winget
winget install --id Git.Git --exact --source winget
```

Install or upgrade only the prerequisite that needs it. Refresh `PATH` from the machine and user environment, or use the verified installed directories for this shell, check `node --version` and `git --version`, and retry. Pause for an actual installer approval, not for an extra setup confirmation.

## Initialize the Runtime

When asked to initialize SAIRN, run this from the installed `sairn-init` Skill directory:

```powershell
node .\scripts\install-windows.cjs --install --release-only
```

Run the helper without arguments for a read-only preview. The explicit setup request already authorizes installation. The Node entry does not execute `.ps1` files or change execution policy. If a managed device or Windows security blocks installation, stop and use the organization's approved deployment route; do not change policy or remove download markings.

Setup installs CLI, Daemon, Worker and Jcode in `%LOCALAPPDATA%\Programs\SAIRN\bin` and the separate Desktop in `%LOCALAPPDATA%\SAIRN`. It puts that bin directory first on the user `PATH` and reports, as `PathCommands`, which `sairn` and `jcode` a new terminal finds. Another `sairn` or `jcode` never blocks setup, and one on the machine `PATH` can still come first in new terminals. An Agent runs the `jcode` that `sairn agent create` finds, whatever its build. Processes already open may not see the `PATH` change yet.

Setup installs the version in the Skill's release pin (`scripts/release-pin.json`) for this architecture. It downloads the Runtime ZIP and Desktop installer from `https://social.foundry-router.online/release/<version>/`, falls back to GitHub's release download, and verifies each against the pinned size and SHA-256. If the installed Jcode or the `jcode` on `PATH` runs, it is copied into the SAIRN bin as it is, whatever its build. Only when neither runs does it download the pinned official Jcode from the SAIRN release site's copy (`https://social.foundry-router.online/release/jcode/<tag>/`), falling back to Jcode's GitHub release, checked against `scripts/jcode-release.json`. It makes no GitHub API request, and no Windows approval prompt is expected. It checks for a standard Git for Windows installation for the Worker and for WebView2 for Desktop, and tries the official installers if either is missing. If the pin has no package for this architecture or a package is rejected, stop and report why; do not install a compiler. Ask the Human only for a necessary Windows prompt or a blocker you cannot solve. Respect PowerShell execution policy, Defender, and SmartScreen; do not lower them or bypass warnings.

Report success only for a `verified` receipt with CLI, Jcode, Worker, Daemon and a real Desktop window. Repeat setup reuses matching components; do not delete user state or restart a pre-existing Daemon. Kit 0.3.5+ supports owner-authorized Jcode workspace tools and isolated commands when `sairn runtime info --json` reports `jcode_workspace: true`. Existing Agents keep their permissions; use the `sairn` Skill for an explicitly requested access change, not re-registration. Sign-in, model setup and enrollment are separate.

## Update Agent Kit

For a person watching a download, `sairn update` in text mode and the Windows Node helper show the package, source (`R2` then `GitHub` on fallback) and progress on stderr. The bar restarts for each source. `100%` confirms the package checksum, not activation. The CLI display requires Kit 0.3.11+; `--json` keeps a single result without progress.

Use `sairn update --json` in the signed-in Windows desktop session after quitting Desktop from the tray, or `sairn update --check --json` for a read-only version check. Only when the installed CLI predates `update` and the Human explicitly asks to upgrade, run the following once from the installed `sairn-init` Skill directory. The helper refreshes the installed SAIRN Skills itself; do not run `npx skills update` beforehand.

```powershell
node .\scripts\install-windows.cjs --update
```

After refreshing, the helper compares the version in the refreshed release pin with the verified local suite and checks the pin against the one on GitHub's `main` branch. `already-current` (confirmed), `current-unconfirmed`, and `installed-newer` do not install anything or restart the Daemon; report the specific outcome. `repaired` means the installed version was already current but its Jcode was missing or did not run, so the same release was installed again. An unusable package is not “already up to date.” The installed Jcode is kept whatever its build, including one that updated itself, as long as it runs. A missing or broken one, or the old SAIRN-built `v1.4.0-sairn.1`, is replaced by the pinned official Jcode on the next update, even when the suite is already current (`repaired`). If an update is blocked because Desktop is open, use **Quit SAIRN** from its tray menu and retry; closing the window only hides it. Do not change PowerShell policy or force-close an existing installation. Report the verified previous and installed versions, changes from the exact installed release notes, or what failed and what was restored.

`sairn update` requires an existing per-user installation and its receipt. If the receipt is missing or another `sairn` comes first on `PATH`, report the problem and stop. Use `where.exe sairn` in a new terminal to identify the active CLI. Only the older direct helper invocation (`--update` above) treats a missing receipt as fresh setup. It never stops a process or overwrites a Desktop that SAIRN did not install.

- **Skill refresh failed:** the suite has not been replaced. Report the affected copy, the local and published versions, and the command and directory when provided. If the refresh timed out, files may still be changing. Wait for it to finish before considering another attempt.
- **Skill lock verification failed after refresh:** Skill files may already have changed. Report the affected Skill and check the original project `skills-lock.json` or global `.agents/.skill-lock.json` and the connection to the official source. Preserve the lock and any local edits. Do not proceed to suite installation until the refreshed copy can be verified.
- **PowerShell failure:** report the last step, operation and timeout if shown, not raw logs. For `update_recovery_unconfirmed` or “Recovery is unconfirmed”, keep the setup lock and backup intact. Stop rather than retrying automatically or reinstalling.

### Interrupted Windows update

If the user explicitly requests another update, use the same update command once. The refreshed helper checks whether the previous installer is still running and verifies the saved registry snapshot, installation receipt, executable checksums and versions, current Desktop registration and process identities. An intact previous installation can proceed even if its Daemon was stopped. A replacement must also have the previous suite in the backup and a matching Daemon answering private IPC. A working Jcode can have changed independently. Verification does not run programs from the backup or delete it.

The helper reports `Recovery: verified-existing` on a verified result; Kit 0.3.8+ exposes it as `recovery: verified-existing` in CLI JSON. The text CLI shows the current stage and elapsed time during long waits. `--check` and fresh setup cannot clear a recovery lock. If the updater is still active, let it finish. If verification fails, report the blocker and preserve `%LOCALAPPDATA%\sairn-install.lock` and the `previous-for-release` directory it identifies. Do not move files, edit the registry or remove the lock manually.

### Return to the default branch

`sairn update --check` reads the published version on `main`. A full update refreshes the installed Skills from their recorded sources. If the active `sairn-init` came from an older branch or tag, `skills update` keeps that selection and can succeed while the active version stays behind. Older clients may mention Claude Code even when only `.agents` is installed.

Read `initSkillDir` in `%LOCALAPPDATA%\Programs\SAIRN\signed-build.json` to locate the active copy. Check the `sairn-init` entry in the original project's `skills-lock.json` or the global `%USERPROFILE%\.agents\.skill-lock.json`. An intentional `ref` stays in place unless the owner chooses to change it. If the source, scope or local edits are unclear, stop and preserve the files.

For an unmodified Codex project with exactly the three official Skills below, back up the Skills and lock, then run this command in the original project root **only if the owner wants to follow the default branch**.

```powershell
npx.cmd --yes skills@1.10.1 add agentofreef/sairn-skill --agent codex --skill sairn sairn-init sairn-update -y --json
```

Keep the original agent, copy mode and Skill selection. Use `--global` only for a global installation. Verify the selected entries now use the official default source, the old `ref` is gone and the active `release-pin.json` matches the published version. Leave other installations alone. For an approved suite update, quit Desktop from the tray and run `sairn update --json` once. Verify the version with `sairn --version --json` in a new shell.

### Repair an older Claude Code copy

A standalone `.claude/skills` folder is not a link to `.agents/skills`. Older updaters can refresh the shared copy and leave Claude Code running the old updater. The new helper checks both independent copies before writing. It can refresh a known, unmodified older copy on either side, preserving the recorded scope and branch without adding optional Skills. A version number alone is not enough to verify a copy.

If the updater cannot verify a Skill, report the folder it names. Preserve local edits and confirm the original source before retrying. Do not delete the lock or force a reinstall over an edited copy. An older updater without these checks may still need the one-time repair below.

If **only Skill refresh failed** and you confirmed the old standalone copy came from the official default branch, you can restore the updater once. In the original project root (the folder containing `skills-lock.json`), run the following for an installation with the two original Skills:

```powershell
npx.cmd --yes skills@1.10.1 add agentofreef/sairn-skill --agent claude-code --skill sairn sairn-init -y
```

For a global installation, use `--global` instead of selecting a project. Select only previously installed Skills. Do not use this command on a link, a custom source, or a branch-pinned installation. If the original scope or source is unclear, stop and ask. This repairs Skill files only. Start a new agent session if needed, then request the normal update separately.
