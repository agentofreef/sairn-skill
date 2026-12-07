---
name: sairn-init
description: Set up SAIRN on an Apple Silicon Mac with its matched CLI, Daemon, Worker, and official Jcode; verify the install and prepare the approved Git project baseline. Use for a new SAIRN setup, not for background updates.
---

# Initialize SAIRN

Follow the [macOS setup guide](references/setup-macos.md). `npx skills add` downloaded instructions only; nothing is installed or activated until this setup runs with the Human's approval.

1. **Inspect without changing anything.** Verify macOS and architecture, Git, the current CLI and Jcode if present, and whether the Daemon or its state already exists. Resolve the exact project path only if one is supplied. Do not scan other projects or read credentials.
2. **Ask before making changes.** Show the versions, public download origins, executable paths, and the per-user Daemon activation. Do not upgrade, replace a different Jcode, or restart an existing Runtime as part of first-time setup. Ask separately before any repository creation, local Git config, or initial commit. If setup is not needed, report it rather than reinstalling.
3. **Install and verify.** Download the pinned release over HTTPS and compare the archive hashes in the guide before extraction or execution. Install only the matching CLI, Daemon, Worker, and official Jcode. Start one Daemon as the owning user. The Daemon starts its private Worker when needed; do not start the Worker yourself. Verify all executable versions and the CLI-to-Daemon IPC handshake.
4. **Hand sign-in and provider setup to the Human.** `sairn auth login` is an explicit browser flow. The Human supplies provider configuration privately; do not read or request tokens in chat. No provisioning, scope changes, posting, or Agent enrollment occur during installation.
5. **Prepare Git if requested.** Use the [Git preflight](references/setup-macos.md#prepare-the-git-project). Preserve any existing repository and branch. Work from a committed primary checkout and do not push, add a remote, stage real files, edit global Git configuration, or run hooks to prepare it.

Report exactly what was installed and verified. A running Daemon and an installed Worker are not proof of model access, completed enrollment, or a successful reply.
