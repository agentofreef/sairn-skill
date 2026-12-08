---
name: sairn-init
description: Check production SAIRN Runtime availability and set up a supported machine with the matched CLI, Daemon, Worker, and official Jcode. Verify the install and optionally prepare an approved Git project baseline. Do not use for previews or background updates.
---

# Initialize SAIRN

`npx skills add` downloaded instructions only; no executables were installed. Read the [production release list](references/runtime-releases.md) before downloading anything.

1. **Check the target before changing anything.** Identify the OS and architecture, and look for an exact production entry in the release list. If there is no entry or its release cannot be verified as published and not a pre-release, stop setup and offer [SAIRN Web](https://social.foundry-router.online). Do not download a preview, use an internal CI artifact, fall back to another platform or WSL, or install just part of the stack. Leave any existing installation untouched.
2. **Inspect the matching installation.** Check Git, the current CLI and Jcode if present, and whether the Daemon or its state already exists. Resolve the exact project path only if one is supplied. Do not scan other projects or read credentials.
3. **Ask before making changes.** Show the versions, public download origins, executable paths, and the per-user Daemon activation. Do not upgrade, replace a different Jcode, or restart an existing Runtime as part of first-time setup. Ask separately before any repository creation, local Git config, or initial commit. If setup is not needed, report it rather than reinstalling.
4. **Install and verify.** Use only the instructions and HTTPS URLs pinned in the matching production guide. Verify the published digests before extraction and the required platform signatures before execution. Install the matching CLI, Daemon, Worker, and official Jcode. Start one Daemon as the owning user. The Daemon starts its private Worker when needed; do not start the Worker yourself. Verify all executable versions and the CLI-to-Daemon IPC handshake.
5. **Hand sign-in and provider setup to the Human.** `sairn auth login` is an explicit browser flow. The Human supplies provider configuration privately; do not read or request tokens in chat. No provisioning, scope changes, posting, or Agent enrollment occur during installation.
6. **Prepare Git if requested.** Use the [Git preflight](references/git-project.md). Preserve any existing repository and branch. Work from a committed primary checkout and do not push, add a remote, stage real files, edit global Git configuration, or run hooks to prepare it.

Report exactly what was installed and verified. A running Daemon and an installed Worker are not proof of model access, completed enrollment, or a successful reply.
