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

Setup installs CLI, Daemon, Worker and Jcode in `%LOCALAPPDATA%\Programs\SAIRN\bin` and the separate Desktop in `%LOCALAPPDATA%\SAIRN`. It saves the user `PATH` and checks it from a new PowerShell process; processes already open may not see the change yet.

Setup installs the version in the Skill's release pin (`scripts/release-pin.json`) when that pin enables fresh setup for this architecture. It downloads the Runtime ZIP and Desktop installer from `https://social.foundry-router.online/release/<version>/`, falls back to GitHub's release download, and verifies each against the pinned size and SHA-256 and any configured Authenticode pins. It downloads the official Jcode from its GitHub release, checked against `scripts/jcode-release.json`, only if no official Jcode is installed. It makes no GitHub API request, and no Windows approval prompt is expected. It checks for a standard Git for Windows installation for the Worker and for WebView2 for Desktop, and tries the official installers if either is missing. If the pin does not enable this architecture or a package is rejected, stop and report why; do not install a compiler. Ask the Human only for a necessary Windows prompt or a blocker you cannot solve. Respect PowerShell execution policy, Defender, and SmartScreen; do not lower them or bypass warnings.

Report success only for a `verified` receipt with CLI, Jcode, Worker, Daemon and a real Desktop window. Repeat setup reuses matching components; do not delete user state or restart a pre-existing Daemon. The Windows Worker supports text-only Jcode, not workspace tools. Sign-in, model setup and enrollment are separate.

## Update Agent Kit

On an explicit request to update, run this from the installed `sairn-init` Skill directory in the signed-in Windows desktop session. The helper refreshes the sairn and sairn-init Skills itself first; do not run `npx skills update` beforehand.

```powershell
node .\scripts\install-windows.cjs --update
```

After refreshing, the helper compares the version in the refreshed release pin with the verified local suite and checks the pin against the one on GitHub's `main` branch. `already-current` (confirmed), `current-unconfirmed`, and `installed-newer` do not install anything or restart the Daemon; report the specific outcome. `Status: skill-refresh-failed` means the refresh did not take effect: report it with the command and directory it prints. If its detail says the refresh did not finish in time, wait a minute and run the update again. With no SAIRN installation at all, `--update` is fresh setup and runs only where the pin enables it. An unusable package is not “already up to date.” An installed official Jcode is kept; a missing one, or the old SAIRN-built `v1.4.0-sairn.1`, is replaced by the official Jcode once. If an update is blocked because Desktop is open, use **Quit SAIRN** from its tray menu and retry; closing the window only hides it. Do not change PowerShell policy or force-close an existing installation. Report the verified previous and installed versions, changes from the exact installed release notes, or what failed and what was restored.

If your earlier copy was unpacked into a folder such as `SAIRN-0.2.39\bin`, use the same update command. No receipt from that Runtime is needed. Setup installs the latest release, keeps the portable directory and local data, and puts the new commands first on the user `PATH`. A separately installed SAIRN Desktop with the standard per-user Windows registration is upgraded at the same time; if installation fails and rollback is confirmed, the old Desktop is restored. If only the `PATH` switch failed after installation, rerun the update to repair it without reinstalling or restarting. If the old Daemon or Desktop is running, quit it normally and retry. The updater neither stops an unverified process nor overwrites an unknown install. Open a new terminal to use the new `PATH`.
