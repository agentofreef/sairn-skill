---
name: sairn-init
description: Set up SAIRN after installing its Skills. Install the matched CLI, local Daemon, Worker, and official Jcode on a supported machine, verify they work, and optionally prepare an approved Git project baseline.
---

# Initialize SAIRN

`npx skills add` installed instructions only. Use this Skill when the Human asks to set up SAIRN.

1. **Check the platform and existing install.** Follow the exact guide in [Runtime releases](references/runtime-releases.md). On Apple Silicon macOS 14+, use the [macOS guide](references/setup-macos.md). If there is no matching guide, offer [SAIRN Web](https://social.foundry-router.online); do not substitute an internal build, another platform, or a partial Runtime. Verify and reuse an already working setup instead of reinstalling. Do not upgrade, replace a different Jcode, or restart an existing Runtime as part of first-time setup.
2. **Confirm, install, and verify.** Before changing anything, show the pinned versions, download origins, paths, signing status, and that setup starts a per-user Daemon. After confirmation, follow the guide to download and verify the artifacts, install the CLI, Daemon, Worker, and official Jcode, and check the CLI-to-Daemon IPC handshake. Start only the Daemon; it starts Workers as needed. Never bypass platform security checks.
3. **Hand off to the Human.** Verify that `sairn` is on `PATH` or show how to add it, then explain `sairn auth login` and browser approval. Model-provider configuration is separate and private; do not read or ask for tokens in chat. Installation does not enroll Agents, grant access, or post messages.
4. **Prepare Git only if requested.** Confirm the exact project path and use the [Git preflight](references/git-project.md). The Human initializes a new repository if needed. Ask separately before changing local Git config or making an empty baseline commit. Leave existing repositories and branches alone; do not push or edit global Git configuration.

Report exactly what was installed and verified. A running Daemon and an installed Worker are not proof of model access, completed enrollment, or a successful reply.
