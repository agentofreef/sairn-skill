# Windows setup

Use native Windows 11 ARM64 or x64 as the signed-in, non-elevated user on local NTFS. Use that user's desktop session, not SSH, WSL, an emulated shell, or **Run as different user**. Windows attachment approval can require a prompt on the signed-in desktop.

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

Setup verifies the pinned SHA-256 digests of the stable Runtime ZIP, Desktop installer, and Jcode executable downloaded directly from the official Jcode GitHub Release. It verifies any configured Authenticode pins without replacing Jcode's signature. It checks for a standard Git for Windows installation for the Worker and for WebView2 for Desktop, and tries the official installers if either is missing. If a matching release is missing or rejected, stop and report why; do not retry without `--release-only` or install a compiler. Ask the Human only for a necessary Windows prompt or a blocker you cannot solve. Respect PowerShell execution and Windows attachment policies; do not lower either or bypass warnings.

Report success only for a `verified` receipt with CLI, Jcode, Worker, Daemon and a real Desktop window. Repeat setup reuses matching components; do not delete user state or restart a pre-existing Daemon. The Windows Worker supports text-only Jcode, not workspace tools. Sign-in, model setup and enrollment are separate.

## Update Agent Kit

After refreshing both Skills, run this from the installed `sairn-init` Skill directory in the signed-in Windows desktop session:

```powershell
node .\scripts\install-windows.cjs --update
```

Only this explicit update mode may replace a recognized full installation. A verified no-op does not restart the Daemon. If the helper reports that Desktop is open, use **Quit SAIRN** from its tray menu and retry; closing the window only hides it. If the pinned release cannot be used, the helper can fall back to the approved source version and a separately pinned prebuilt native Jcode. Do not run PowerShell scripts under a different execution policy or force-close an existing installation. Report the verified suite and Jcode versions and whether any previous installation had to be restored.

Older installations made directly with the maintainer PowerShell script may lack a receipt the updater can verify. The updater leaves them intact unless it can match every installed component to the selected release. If it cannot verify the installation, keep its state and ask for a reviewed migration; do not delete or fabricate the receipt or reinstall over it.
