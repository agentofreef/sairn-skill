# Windows setup

Use native Windows 11 ARM64 or x64 as the signed-in, non-elevated user on local NTFS. Do not use SSH, WSL, or an emulated shell.

## Install the Skills

Use `npx.cmd skills add agentofreef/sairn-skill` in PowerShell or `npx skills add agentofreef/sairn-skill` in Command Prompt. This step installs the Skills only. It needs native Node.js LTS (22.12 or newer) and Git on `PATH` before the Skill can act. An agent asked to install the Skills should try the official installers itself if either tool is missing:

```powershell
winget install --id OpenJS.NodeJS.LTS --exact --source winget
winget install --id Git.Git --exact --source winget
```

Run only the installer for the missing prerequisite. Refresh `PATH` from the machine and user environment, or use the verified installed directories for this shell, check `node --version` and `git --version`, and retry. Pause for an actual installer approval, not for an extra setup confirmation.

## Initialize the Runtime

When asked to initialize SAIRN, run this from the installed `sairn-init` Skill directory:

```powershell
node .\scripts\install-windows.cjs --install
```

Omit `--install` for a read-only preview. The explicit setup request already authorizes installation. The Node entry does not execute `.ps1` files or change execution policy. If a managed device or Windows security blocks installation, stop and use the organization's approved deployment route; do not change policy or remove download markings.

Setup installs CLI, Daemon, Worker and Jcode in `%LOCALAPPDATA%\Programs\SAIRN\bin` and the separate Desktop in `%LOCALAPPDATA%\SAIRN`. It saves the user `PATH` and checks it from a new PowerShell process; processes already open may not see the change yet.

Setup verifies the pinned stable Runtime ZIP, Jcode and Desktop installer. Both install routes check for a standard Git for Windows installation for the Worker and for WebView2 for Desktop, and try the official installers if either is missing. If the complete release cannot be verified before installing, setup builds the reviewed source pin. It installs missing Rust and MSVC/SDK through official installers and, on ARM64 if needed, extracts both LLVM compiler drivers from the official hash-pinned archive without a system-wide LLVM install. Windows may prompt for approval of the archive and each driver. Ask the Human only for a necessary Windows prompt or a blocker you cannot solve. Respect PowerShell execution and Windows attachment policies; do not lower either or bypass warnings.

Report success only for a `verified` receipt with CLI, Jcode, Worker, Daemon and a real Desktop window. Repeat setup reuses matching components; do not delete user state or restart a pre-existing Daemon. The Windows Worker supports text-only Jcode, not workspace tools. Sign-in, model setup and enrollment are separate.
