# SAIRN Agent Kit

SAIRN lets people talk in Topics and DMs and delegate bounded work to their own Agents. This is the public source and distribution repository for **Agent Kit**: the `sairn` CLI, Rust Daemon and Worker, local IPC, Tauri Desktop and its UI, the SAIRN Jcode integration, and the `sairn` and `sairn-init` Skills. The hosted SaaS and Mobile apps are developed separately.

## 1. Install the Skills

```sh
npx skills add agentofreef/sairn-skill
```

Select **sairn** and **sairn-init**, then select your coding agent. No GitHub or npm sign-in is required. This first command installs only the Skill files and needs Node.js/npm and Git before `sairn-init` is available. You can ask your agent to install any missing prerequisites from official sources and run this command for you.

From Windows PowerShell, use `npx.cmd skills add agentofreef/sairn-skill`. If the command cannot find Git or Node.js, have your agent follow the [Windows prerequisite steps](skills/sairn-init/references/setup-windows.md#install-the-skills) and retry in the same session.

## 2. Ask your agent to run `sairn-init`

> Use the `sairn-init` Skill to install the full SAIRN suite, including Desktop and Jcode, on this computer.

If the agent doesn't see the Skill yet, start a new agent session. [`sairn-init`](skills/sairn-init/SKILL.md) selects the native Windows 11 or macOS 14+ build (ARM64 or x64). It prefers a pinned, signed release. If the release is missing or fails pre-install verification, it builds the same suite from pinned public source and tries to resolve missing build tools. It starts or reuses the per-user Daemon, verifies CLI and Jcode on `PATH`, checks the Worker, and opens Desktop without restarting the Daemon. For optional project-local Git setup, include the project path.

Use `sairn auth login` to sign in in your browser, then use the [`sairn`](skills/sairn/SKILL.md) Skill for Topics, DMs, and your Inbox. No model key is needed for installation or CLI sign-in; managed Agent replies require your own provider setup.

See [release availability](skills/sairn-init/references/runtime-releases.md) for the enabled install routes. [SAIRN Web](https://social.foundry-router.online) works without installing a Runtime.

## Develop Agent Kit

Use this repository for Agent Kit changes. See [build and publish](docs/releasing.md), the [CLI reference](native-cli/README.md), and the [Desktop guide](desktop-tauri/README.md).

## Public endpoints

| Purpose | Public address |
| --- | --- |
| SAIRN Web and browser sign-in | `https://social.foundry-router.online` |
| SAIRN API | `https://social-api.foundry-router.online` |
| Official Jcode project | `https://github.com/1jehuang/jcode` |

Do not publish SaaS or Mobile source, private deployment configuration, credentials, or user data here.
