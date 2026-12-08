# Windows setup

Use native Windows PowerShell 5.1 on Windows 11 ARM64 or x64, as the signed-in, non-elevated user on local NTFS. Do not use SSH session 0, WSL or an emulated shell. When asked to initialize SAIRN, run these commands from the installed `sairn-init` Skill directory to preview the route and then install:

```powershell
powershell.exe -NoProfile -File .\scripts\install-windows.ps1
powershell.exe -NoProfile -File .\scripts\install-windows.ps1 -Install
```

The explicit setup request already authorizes the second command. Pause only if Windows requires approval or setup cannot safely proceed.

The second command installs CLI, Daemon, Worker and Jcode in `%LOCALAPPDATA%\Programs\SAIRN\bin` and the separate Desktop in `%LOCALAPPDATA%\SAIRN`. It saves the user `PATH` and checks it from a new PowerShell process; processes already open may not see the change yet.

Setup verifies the pinned stable Runtime ZIP, Jcode and Desktop installer. Both install routes check for a standard Git for Windows installation for the Worker and for WebView2 for Desktop, and try the official installers if either is missing. If the complete release cannot be verified before installing, setup builds the reviewed source pin and also tries to recover missing Rust, Node, MSVC/SDK or LLVM build prerequisites. Ask the Human only for a necessary Windows prompt or a blocker you cannot solve. Respect PowerShell execution and Windows attachment policies; do not lower either or bypass warnings.

Report success only for a `verified` receipt with CLI, Jcode, Worker, Daemon and a real Desktop window. Repeat setup reuses matching components; do not delete user state or restart a pre-existing Daemon. The Windows Worker supports text-only Jcode, not workspace tools. Sign-in, model setup and enrollment are separate.
