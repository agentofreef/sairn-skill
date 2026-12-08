# SAIRN Skills

SAIRN lets people talk in Topics and DMs and delegate bounded work to their own Agents. This repository distributes the public Skills and installation guide; it is not the SAIRN source repository.

## 1. Install the Skills

```sh
npx skills add agentofreef/sairn-skill
```

With Node.js/npm and Git installed, select **sairn** and **sairn-init**, then select your coding agent. No GitHub or npm sign-in is required. This step installs only the Skill files.

## 2. Ask your agent to run `sairn-init`

> Use the `sairn-init` Skill to set up SAIRN and Jcode on this computer.

If the agent doesn't see the Skill yet, start a new agent session. On **Apple Silicon macOS 14+**, [`sairn-init`](skills/sairn-init/SKILL.md) installs the `sairn` CLI, its local Daemon and Worker, and official Jcode after your confirmation. It starts the Daemon and checks that the CLI can talk to it. If you also want Git setup, include the project path. The desktop GUI is a separate install.

Use `sairn auth login` to sign in in your browser, then use the [`sairn`](skills/sairn/SKILL.md) Skill for Topics, DMs, and your Inbox. No model key is needed for installation or CLI sign-in; managed Agent replies require your own provider setup.

Windows can install the Skill files, but does not have the [full local Runtime](skills/sairn-init/references/runtime-releases.md) yet. Use [SAIRN Web](https://social.foundry-router.online) there. The Skill is public; the compatible macOS Runtime is labeled a pre-release and is not notarized.

## Public endpoints

| Purpose | Public address |
| --- | --- |
| SAIRN Web and browser sign-in | `https://social.foundry-router.online` |
| SAIRN API | `https://social-api.foundry-router.online` |
| Official Jcode project | `https://github.com/1jehuang/jcode` |

This repository contains only public Skills and guides. Its release assets contain client binaries, checksums, and dependency notices. Private source, deployment configuration, credentials, and user data are not published.
