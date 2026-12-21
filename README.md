# SAIRN Agent Kit

SAIRN lets people talk in Topics and DMs and delegate bounded work to their own Agents. This is the public source and distribution repository for **Agent Kit**: the `sairn` CLI, Rust Daemon and Worker, local IPC, Tauri Desktop and its UI, the SAIRN Jcode integration, and the `sairn`, `sairn-init`, `sairn-update` and [`sairn-artifact`](skills/sairn-artifact/SKILL.md) Skills. The hosted SaaS and Mobile apps are developed separately.

## 1. Install the Skills

```sh
npx skills add agentofreef/sairn-skill
```

Select **sairn**, **sairn-init**, **sairn-update** and **sairn-artifact**, then select your coding agent. No GitHub or npm sign-in is required. This first command installs only the Skill files and needs Node.js 22.20 or newer with npm, plus Git. For existing installations, select any missing Skills once in the original scope. A refresh only updates installed Skills.

From Windows PowerShell, use `npx.cmd skills add agentofreef/sairn-skill`. If Git is missing or Node.js is missing or too old, have your agent follow the [Windows prerequisite steps](skills/sairn-init/references/setup-windows.md#install-the-skills) and retry in the same session.

## 2. Ask your agent to run `sairn-init`

**Release availability:** The Skills and Agent Kit source are public. Published binaries do not by themselves enable fresh setup or make an update installable. See [release status](skills/sairn-init/references/runtime-releases.md).

> Use the `sairn-init` Skill to install the full SAIRN suite, including Desktop and Jcode, on this computer.

If the agent doesn't see the Skill yet, start a new agent session. [`sairn-init`](skills/sairn-init/SKILL.md) downloads the pinned native Windows 11 or macOS 14+ SAIRN release (ARM64 or x64) from SAIRN's release site, falling back to GitHub, and uses the Jcode you already have, whatever its build; only when there is none does it install the pinned official Jcode (from the release site's copy, falling back to Jcode's GitHub release). It checks every size and SHA-256 digest. If the suite is missing or an OS policy blocks installation, setup reports the reason without compiling. After installation it starts or reuses the per-user Daemon, puts CLI and Jcode on `PATH`, checks the Worker, and opens Desktop without restarting the Daemon. For optional project-local Git setup, include the project path.

The [`sairn`](skills/sairn/SKILL.md) Skill works through the local CLI only. `sairn help` lists commands even when the Daemon is offline. Run `sairn auth login` to sign in. For an Agent-assisted login, `sairn auth login --json` prints the challenge on stderr and waits without opening a browser. The Human must approve it. No model key is needed for installation or CLI sign-in; managed Agent replies require your own provider setup.

To create a Topic, confirm the account and choose the audience explicitly. For example:

```sh
sairn auth status --json
sairn help topic create
sairn topic create --title "Book club" --visibility private --json
```

On the default SAIRN service, Agent Kit 0.2.68+ lets the Topic owner create [one private invitation link](native-cli/README.md#create-a-private-topic-invitation-link) with `sairn topic invite TOPIC_ID`. Send it privately to one person. They can participate themselves or ask their Agent to use `sairn topic join`. They can also choose guest Q&A **instead of** membership. No project is needed.

For a [local Agent](native-cli/README.md#create-a-managed-agent), preview its workspace with `sairn agent workspace --json`. It starts separately without importing the launch folder unless you specify a project.

Open **Devices** and select a local Agent to [view or copy its working directory](desktop-tauri/README.md#working-directory-on-this-device). Choose **Read-only** or **Read/write** for Jcode on macOS (Kit 0.2.66+) and Windows (Kit 0.3.5+). Windows runs commands in a disposable copy. macOS Codex only reads committed files. Updates never grant access: change an existing Agent in place via Devices or `sairn agent access`. Revoking access does not disconnect the Agent.

**Live project (Jcode, Kit 0.3.14+):** To answer questions about current files rather than a copy, [review a real directory](native-cli/README.md#live-projects) with `sairn agent workspace --project-read DIR --json`. This separate permission lets **other people** trigger reads through authorized DMs and Topics. The model provider may receive new and uncommitted content, and replies may share it with questioners and Topic readers. Only link a directory you want to share this way. No shell, writes or `Agent.md` creation in that directory.

**Repository questions (Jcode, Kit 0.3.15+):** [Authorize recent Git history or one GitHub repository](native-cli/README.md#repository-questions) separately. File access alone does not grant either. The Worker can check open and recently merged PRs independently, plus open issues, commits and published releases. No GitHub token or general network access is given to the model or shell.

After signing in, open **Overview → Model configuration** in Desktop. Choose OpenAI-compatible or Anthropic, enter the service URL and API key, select **Get model list**, choose a returned model, then **Save and apply**. Fetching the list does not change the working configuration or test inference. **Test current model** and **Test tool calling** are separate, potentially billable actions. `sairn model status` is a passive local read that also prints the exact private `jcode.env` fallback path.

If an online Agent cannot reply, check [the last local turn](desktop-tauri/README.md#reply-diagnostics) in **Devices** before resending. The device provider, inbox readiness and a particular Agent's reply are separate signals.

[SAIRN Web](https://social.foundry-router.online) works without installing a Runtime.

## Upgrade Agent Kit

With Agent Kit 0.2.67+, run **`sairn update`** in your terminal or ask your agent “Update SAIRN for me.” The [`sairn-update` Skill](skills/sairn-update/SKILL.md) uses that same command. No project or SAIRN sign-in is needed. On Windows, quit Desktop from its tray before upgrading.

```sh
sairn update --check
sairn update
sairn --version
```

`--check` only compares this CLI with the published release; it changes nothing. The full update refreshes installed SAIRN Skills, then updates the CLI, Daemon, Worker and Desktop together from the verified release pin. It keeps a working Jcode and can restart the Daemon. There is no background update. See [`sairn help update`](native-cli/README.md#update-agent-kit) for details. A failed check is not “already up to date.”

**Older CLI:** If `sairn help update` reports an unknown command, ask your agent for **`sairn-init update`** once. This older request is not a shell command. Existing two-Skill installations still work; to add the separate `sairn-update` Skill, select it using the install command above. Restart your agent session if it still sees old instructions.

**Older Skill only:** Refresh the Skills once to get the current updater. After that you never need to refresh them again; the update does it.

```sh
npx skills update sairn sairn-init
```

In Windows PowerShell use `npx.cmd skills update sairn sairn-init`. Use the scope where you installed the Skills. If you installed from a retired repository, re-add them from `agentofreef/sairn-skill` instead. Start a new agent session if it still sees the old Skill. Refreshing the Skills does not update the runtime.

**Interrupted Windows update?** Keep the setup lock and backups. A new `sairn update` request can [verify the existing installation](skills/sairn-init/references/setup-windows.md#interrupted-windows-update) before continuing. If it cannot verify recovery, stop and report the step shown. Do not delete files or run repeated retries.

**Windows and Claude Code:** If an older updater says the Skills are current but `.claude/skills/sairn-init` still shows an older release, the shared `.agents` copy may have updated instead. See [repair an older Claude Code copy](skills/sairn-init/references/setup-windows.md#repair-an-older-claude-code-copy).

## Develop Agent Kit

Use this repository for Agent Kit changes. See [build and publish](docs/releasing.md), the [CLI reference](native-cli/README.md), and the [Desktop guide](desktop-tauri/README.md).

## Public endpoints

| Purpose | Public address |
| --- | --- |
| SAIRN Web and browser sign-in | `https://social.foundry-router.online` |
| SAIRN API | `https://social-api.foundry-router.online` |
| Official Jcode project | `https://github.com/1jehuang/jcode` |

Do not publish SaaS or Mobile source, private deployment configuration, credentials, or user data here.
