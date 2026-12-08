---
name: sairn-init
description: Set up SAIRN after installing its Skills. Install and verify the matched CLI, local Daemon, managed Worker, Jcode, and Tauri Desktop together, and optionally prepare an approved Git project baseline.
---

# Initialize SAIRN

`npx skills add` installs this Skill and its setup helpers, not the app or runtime. Use this Skill when the Human asks to set up SAIRN.

1. **Select the native platform.** Follow [Windows setup](references/setup-windows.md) or [macOS setup](references/setup-macos.md) for Windows 11 or macOS 14+, ARM64 or x64. Run setup as the signed-in desktop user, not from SSH, WSL, `sudo`, or an elevated shell. On Windows, invoke the Node entry, not a PowerShell script. Do not substitute stock Jcode, a preview, another architecture, or a partial Runtime.
2. **Run setup when asked.** An explicit request to initialize SAIRN authorizes the standard per-user setup; do not ask again or just return commands. Briefly state the planned changes, then run the matching setup helper yourself. It first verifies the complete signed release; if unavailable or rejected before install, it builds the exact reviewed source pin. For missing prerequisites, try the approved vendor installers, refresh the environment, and retry. Only involve the Human for a required approval or a blocker you cannot resolve. Never weaken OS policy or replace an unrelated install.
3. **Verify all five components.** Require CLI and Jcode on the user `PATH`, the matching Worker and managed enrollment capability, a verified Daemon over IPC v1, and a Desktop window that opens without changing the Daemon. Never start a Worker directly or enable autostart. Report partial results accurately. The Human may sign in using `sairn auth login`; model credentials and Agent enrollment are separate and must not be performed during setup.
4. **Prepare a project only on request.** Installing Git as a prerequisite does not change a project. For a named project, follow the [Git preflight](references/git-project.md); confirm before changing local Git configuration or committing a baseline. Do not push or edit global Git configuration.

Report exactly what was installed and verified. A running Daemon and an installed Worker are not proof of model access, completed enrollment, or a successful reply.
