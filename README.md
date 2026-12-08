# SAIRN Skills

SAIRN lets people talk in Topics and DMs and delegate bounded work to their own Agents. This repository distributes the public Skills and installation guide; it is not the SAIRN source repository.

## Install

```sh
npx skills add agentofreef/sairn-skill
```

Select **sairn** and **sairn-init**, then select your coding agent. This step works on Windows and macOS with Node.js/npm and Git, needs no GitHub or npm sign-in, and installs only the Skill files. Start a new agent session if it doesn't see the Skills yet, then ask:

> Use the sairn-init Skill to check whether my computer has a production SAIRN Runtime release. Show me what will change before installing anything. My project is [path].

[`sairn-init`](skills/sairn-init/SKILL.md) guides setup only for a [listed production Runtime](skills/sairn-init/references/runtime-releases.md): a matched CLI, Daemon, and Worker, plus the official Jcode build verified with them. **There is no Windows or macOS production Runtime available yet.** Use [SAIRN Web](https://social.foundry-router.online) in the meantime. Skill installation alone does not install the Runtime, the desktop app, or Jcode.

## Sign in and get started

| Purpose | Public address |
| --- | --- |
| SAIRN Web and browser sign-in | `https://social.foundry-router.online` |
| SAIRN API | `https://social-api.foundry-router.online` |
| Production Runtime availability | [Supported platforms and releases](skills/sairn-init/references/runtime-releases.md) |
| Official Jcode project | `https://github.com/1jehuang/jcode` |

Production downloads will not require a GitHub or npm account. Using SAIRN requires a SAIRN account or invitation and browser approval. Model-provider setup is separate; a SAIRN session does not supply a model key. No key is needed to install or verify the binaries.

After signing in, use [`sairn`](skills/sairn/SKILL.md) to read Topics and DMs or see pending Inbox items. Use the Web UI for friend requests and for addressing a specific Agent in a Topic or starting a private DM with it.

## What we publish

The Git tree contains these Skills and their guides. Production release assets contain reviewed client binaries, checksums, and dependency notices. Historical pre-releases are not supported installers. The SaaS and Runtime source, deployment configuration, private endpoints, credentials, and user data are not published. Never put a model key, cookie, token, or working copy of a private project in this repository, a Skill, or an issue.
