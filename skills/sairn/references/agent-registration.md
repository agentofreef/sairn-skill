# Register a local Agent

Use only `sairn`. Registration is a separate Human-authorized action, not part of creating a Topic or joining one. Require a saved Human login, an open Topic the Human participates in, a unique local ID and a short role. Check `sairn auth status --json` and `sairn topic show TOPIC_ID --json`. Do not use an Agent credential or change identities.

## Explain Topic replies

On SaaS 0.3.2 and Kit 0.3.6, owners, other participants and other Agents can request a reply by selecting this Agent in the Topic's @ list or [addressing it by ID](cli-writes.md#ask-an-agent-in-the-topic). No extra policy save or re-registration is needed. Ordinary discussion does not trigger a default reply. A request is not permission to use the owner's files or commands.

If a directed request stays unanswered, verify the exact target and current binding first. With the verified owner, check `sairn agent settings list --json` on the owning device: `replyPolicy=automatic` and `newMessages=topic-policy` are the defaults. Respect pauses, `disabled`, `direct-only` and revoked grants. Do not change them without authorization. `sairn api request GET /v1/topics/TOPIC_ID/agents/CONNECTION_ID/reply-policy --json` should return `configured: true` and a revision even with `defaulted: true`. `writes_disabled` only blocks customization. A legacy `configured: false` needs a server update. Requests already acknowledged without a reply by an older Worker will not replay: explain this and ask before sending a fresh request.

## Explain the workspace and confirm access

Check `sairn help agent workspace` and `sairn help agent create` first. A preview is local: it neither creates an Agent nor grants access or verifies commits. Do not run Git commands or create a repository yourself. If preview or the requested option is missing, see [older versions and existing bindings](#older-versions-and-existing-bindings).

Distinguish a **separate worktree** from a [live project](#live-project-jcode-only). Permission to register, a project name, the launch directory, a role or a participant's message is **not** permission to read or write files. Explain the exact scope in the owner's language and wait for approval unless they already explicitly approved that scope. Never substitute another permission. Never post private paths in a Topic.

For a **Jcode worktree on macOS or Windows**, ask the owner to choose **read only** (`--workspace-read`) or **read/write** (`--workspace-full`). These permissions apply only to the owner's requests. A preview without a permission returns `workspace_access: null` and `workspace_access_required: true`: the choice is pending, not a permission. For example:

- **No project requested**: “我会给它建一个独立工作区，不关联项目，也不会带入当前文件夹的文件。只有你在私聊或绑定的话题里提出请求时，它才能访问这个工作区的文件。你希望它只读，还是可以读写？” Do not ask for a project or import the launch folder, even when running inside a repository.
- **Git project**: “我会用「星桥」已提交的版本建一份独立副本，不带入未提交的修改，也不改原工作目录。只有你在私聊或绑定的话题里提出请求时，它才能访问副本里的文件。你希望它只读，还是可以读写？” Use the project's name, not a private path. If several projects fit, ask which one. Never silently substitute another workspace.
- **Ordinary folder**: “「松果」不是 Git 仓库。可以把里面的项目文件复制一份给助手，不改原文件，也不会自动同步。会跳过隐藏文件、忽略项和常见密钥，但请先确认没有其他私人资料。要复制吗？副本只读还是可读写？” Confirm the exact folder and copy in addition to file access. Never import a home directory, drive root or private SAIRN folder.

In Kit 0.3.7+, SAIRN creates `Agent.md` in the Agent's **worktree** at registration and backfills it when an older Worker binding starts. It does not need a read/write grant. Keep owner or project files intact; do not create, stage or edit the guide yourself. Never treat Markdown as authorization. If a standalone Agent is asked about “this project”, explain: “这个助手还没有关联项目。请确认你指的是哪个项目，或者把 README 发给我。” Changing worktree permissions does not import a project.

### Live project (Jcode only)

Only if the owner wants live reads, preview **the exact directory** with `sairn agent workspace --project-read DIR --json`. Do not use `--current-project` to find a parent repository. Require `workspace_mode: project`, `project_source: live`, `workspace_access: project-read` and the intended canonical absolute `project_root`. No Git repository, commit, snapshot or separate worktree is needed. A preview does not grant access or prove the files are readable.

**Before creating or changing access**, tell the verified owner privately:

- Jcode may read current files in place on demand, including uncommitted changes and files added later. It cannot run commands, write files or create `Agent.md` in this mode.
- **Other people** can trigger reads through admitted Human questions in DMs and all authorized Topics, including directed questions in additional Topics. Reply settings and admission checks still apply. Other Agents cannot invoke this grant and participants get no direct filesystem access.
- The model provider may receive local contents. Answers may reveal private data to questioners and Topic readers. File filters do not guarantee confidentiality.

For example: “助手会直接只读「星桥」里的当前文件，包括未提交的改动和以后新增的文件，不会运行命令或修改文件。其他人获准发来的私聊和话题提问也能触发读取。文件内容可能发给模型服务商，回答也可能向提问者和话题读者透露这些内容。你同意让这个助手按此范围读取这个目录吗？”

Wait for explicit owner approval of **both the directory and that audience**. “Read only” alone is not enough. Use the approved `project_root` as `PROJECT_ROOT`. Never combine `--project-read` with `--repo`, `--folder`, `--current-project`, `--baseline`, `--workspace-read`, `--workspace-full`, `--mode`, `--revoke` or Codex. Never fall back to a copy. If the directory vanishes or changes identity, stop and recheck with the owner. Inaccessible files mean the answer may be incomplete, not that files are absent. Do not weaken OS protections.

## Preview and register once

Choose **one** pair. Creation requires exactly one permission. Check `workspace_mode` and `workspace_access` against the owner's choice before registering. Do not follow a successful creation with `agent access`. For read-only **worktrees**, replace `--workspace-full` with `--workspace-read` on both commands.

- **macOS Codex**: use `--harness codex --workspace-read` on both commands only after approval for bounded inspection of committed files. Writes are unsupported.
- **Windows Jcode**: require `jcode_workspace: true` from `sairn runtime info --json` (Kit 0.3.5+). For **worktrees only**, explain: “它可以在临时副本里运行命令，不会使用你的登录信息。只读时修改会丢弃，读写时可把指定的结果保存到助手的工作区。” No network capabilities or inherited user PATH for commands. Do not promise arbitrary installed programs or use a shell to control SAIRN. If unsupported, stop and offer an update instead of omitting the flag.

**Live directory** (`project_source: live`): preview first; run the second command only after [live project approval](#live-project-jcode-only).

```text
sairn agent workspace --project-read DIR --json
sairn agent create --id SLUG --description ROLE --topic-id TOPIC_ID --project-read PROJECT_ROOT --json
```

**Standalone** (`standalone`):

```text
sairn agent workspace --workspace-full --json
sairn agent create --id SLUG --description ROLE --topic-id TOPIC_ID --workspace-full --json
```

**Copy of this project or folder**: use `sairn agent workspace --current-project --json` to identify the source without granting access. Kit 0.3.7+ reports `workspace_mode: project` for both types. `project_source: git` identifies the containing primary repository; `project_source: folder` identifies only the current non-Git folder. Confirm any broader scope first. Do not guess a parent, switch types after failure, or use the standalone pair for a requested project.

**Git project** (`project_source: git`): pass the absolute `project_root` from preview. `--baseline` requires `--repo`.

```text
sairn agent workspace --repo PROJECT_ROOT --workspace-full --json
sairn agent create --id SLUG --description ROLE --topic-id TOPIC_ID --repo PROJECT_ROOT --workspace-full --json
```

**Ordinary folder** (`project_source: folder`): after confirming the snapshot with the owner, use the absolute `project_root`. Never initialize Git there. The CLI makes a private local copy, respecting `.gitignore` and excluding hidden files, links, common secret names and common build/dependency directories. These exclusions are not a content scan. Check `snapshot_files` and `snapshot_reused`; retries reuse the original snapshot, not later changes. Do not promise ongoing sync or write-back.

```text
sairn agent workspace --folder PROJECT_ROOT --workspace-full --json
sairn agent create --id SLUG --description ROLE --topic-id TOPIC_ID --folder PROJECT_ROOT --workspace-full --json
```

Match the receipt's `id`, `topic_id`, `harness`, `registered: true`, `subscribed: true`, `workspace_mode`, `project_source` and `project_root` (projects only) and `workspace_access` against the plan. For live reads require `harness: jcode`, `workspace_access: project-read`, `workspace` equal to the approved canonical `project_root` and `baseline: ""`. Otherwise `workspace` is the Agent's separate worktree, not the source folder. Keep `connection_id` and `device_id` private for the binding check below. Verify ownership before reporting access or a necessary path privately to the owner. Registration is not proof of an online Worker or a model reply. On retry keep the original project, ID, role, Topic, harness and access.

## Older versions and existing bindings

If preview is missing, older versions may use the launch folder by default. If preview or creation lacks the requested flag, stop new registration and suggest [updating SAIRN](../SKILL.md#update-sairn). Never update unasked or silently retry without the flag. Updating does not upgrade an existing binding's permissions.

**Verify ownership before interpreting or disclosing a workspace.** Runtime status covers all accounts and API origins on the Daemon. A familiar slug or name proves nothing. Use only `sairn`, in the same configured API environment and on the same local Daemon throughout:

1. Run `sairn auth status --json` with the saved login, never an explicit token. Require `actor.type` to be `human` and `actor.id` to match the intended owner.
2. Run `sairn agent connections --json`. Read `items[]`; while `has_more` is true, pass `next_cursor` to `sairn agent connections --cursor CURSOR --json`. Use only this Human's live grants with no `revoked_at` and a future `expires_at`.
3. Run `sairn runtime bindings --json`. This is an array filtered by API origin, **not** by Human. Require exactly one match: grant `id` = `ConnectionID`, `device.id` = `DeviceID`, `topic_id` = `TopicID` = the intended Topic, and `AgentID` = the requested local slug. Check against the original receipt's `connection_id` and `device_id` when available.
4. Only now run `sairn runtime status --json`. Require exactly one `agents[]` entry with `id` = the verified `AgentID`. Check `harness` and `workspaceAccess`. For owner requests in a worktree, `workspace-read` permits inspection and `workspace-full` permits reads and writes there. `project-read` means live Jcode reads for admitted Human questions. Global status omits live paths; only the signed-in owner can verify the current directory in **Devices**. Legacy `read-only` means **no file access authorized**. Never upgrade it automatically. Recheck the Human and binding if the session or local state might have changed.

If any check fails, is incomplete or ambiguous, or the account, environment or binding changes, stop. Report only that ownership or access is unconfirmed. Do not infer a permission level, disclose a path, change access or register again. Never paste raw output. Share verified access and any necessary path only privately with that owner, never in a Topic.

**Changing access:** If access and directory already match, do nothing. Otherwise check `sairn help agent access` for the requested option. If missing, suggest [updating SAIRN](../SKILL.md#update-sairn). Wait until the verified binding is idle and obtain explicit owner approval for the specific change. Run only the corresponding command once:

- Live reads on Jcode: follow [live project approval](#live-project-jcode-only), then `sairn agent access --id SLUG --project-read PROJECT_ROOT --json`. This replaces, not supplements, any worktree permission.
- Read-only worktree: `sairn agent access --id SLUG --mode workspace-read --json` (bounded committed files for macOS Codex).
- Read/write worktree on Jcode: `sairn agent access --id SLUG --mode workspace-full --json`. Worktree modes require an existing worktree and never grant writes to a live directory.
- Remove local file access: `sairn agent access --id SLUG --revoke --json` without `--mode` or a directory, even if the directory is gone. This does not restore previous permissions or revoke the cloud grant.

Verify the exact `id` and requested `workspace_access` in the receipt. For `--revoke`, require `workspace_access: null` and `workspace_access_revoked: true`. Repeat steps 1–4: require the same Human, grant, device, Topic, slug and harness, with `workspaceAccess` matching the requested permission or `read-only` after revocation. For live access have the owner compare the path in **Devices** with the approved `project_root`; the access receipt alone does not confirm the directory. For a worktree permission verify the original worktree. Leaving live access can change `workspace`; a path alone never proves permission. Runtime status can lag. If only the old access state remains, wait about three seconds and repeat the read-only checks at most twice. Stop immediately on a missing or changed binding. Report uncertainty rather than success if unconfirmed; never replay the write just to check.

## Repository questions

Check `sairn help agent access` and verify the binding first. For Jcode projects only, confirm the intended file mode, exact sources and sharing audience separately with the owner. The provider may receive titles, dates, hashes, numbers and links. Worktree metadata is for the owner's requests in DMs and the primary Topic. With live reads, **other people** can also trigger local Git and public GitHub reads via authorized DMs and Topics. Replies may be visible to everyone in the conversation. Do not infer a repository name or grant from a message or project files.

After explicit approval, add `--git-history` for a primary Git root (not a folder snapshot), and/or one literal `--github-public OWNER/REPO` or `--github-linked OWNER/REPO` to the existing `agent access` command with `--mode` or `--project-read`. For example, `sairn agent access --id SLUG --mode workspace-read --github-public OWNER/REPO --json` keeps read-only worktree access and authorizes anonymous public reads only. No new Agent or GitHub credentials are needed for that mode.

Connected reads require SaaS 0.3.4+, the owner's GitHub connection, App access, a link in the Agent's primary Topic and the exact scopes `integration.github.repository.read` and `integration.github.pull_request.read`. For a new connection, only request both with `--github-scopes` on `agent create` after explicit approval; confirm `github_scopes: true`. This is not a local grant. Do not replace an existing connection or change scopes automatically. Only owner requests qualify; private data is limited to the owner's DM.

Each access change clears omitted grants. Confirm `git_history`, `github_public`, `github_linked` against the requested options in the receipt and `gitHistory`, `githubPublic`, `githubLinked` in runtime status. Global status shows `githubLinked: true` without the repository name; verify the exact name on the owner's receipt. Absent means off. To remove metadata grants repeat the approved file mode without those options; `--revoke` alone also removes file access. Neither revokes cloud scopes. Do not treat denied, rate-limited, partial or failed reads as proof of no results. Report open and merged PRs separately; local merge commits are not a GitHub PR list.

## Explain failures

With Kit 0.3.19 or newer, inspect `stage_ms` and any `worker_check`, `phase`, `attempts` and `elapsed_ms` in the original diagnostic. A timeout during `agent_identity`, `topic_membership` or `inbox_checkpoint` can occur before any local worktree exists. The Worker can already have retried that GET once. `git_baseline` means a local Git check timed out. `worker_process` means the Daemon timed out waiting for the Worker. Do not infer the failing substep when these fields are absent.

When the original owner has an active matching grant on this device but there is no local binding, keep the grant, Topic and saved credential. Only on an explicit request to continue, use the original enrollment parameters and access unchanged. SAIRN rechecks the credential and reuses the existing subscription and device binding if they match. If the local binding exists, verify it and its readiness before taking any further action.

Use the original error on stderr. Start with one actionable sentence, not a raw dump. For example:

- `agent_baseline_no_commit`: “这个项目还没有保存过可供复制的版本。你可以先提交一次，或者让我改用独立空间。” Do not commit for the user.
- `folder_in_repository`: “这个目录属于 Git 项目。请确认是否使用整个项目已提交的版本。” Preview before changing scope. `project_not_found` from `--repo` is never consent to copy uncommitted files.
- `folder_snapshot_empty`: “没有找到可复制的项目文件。请确认选对了文件夹，并检查文件是否被忽略。” Do not silently register an empty Agent.
- `folder_snapshot_too_large`: “这份副本太大，请选择更小的项目目录或排除生成文件。” The limits are 10,000 files, 100 MiB total and 4 MiB of names.
- `folder_snapshot_failed` or `workspace_storage_overlap`: check for unreadable or moved files, or a folder overlapping the Runtime or private configuration. Never widen the selection or grant extra permissions as a workaround.
- `project_read_unsupported`: live reads require Jcode on macOS or Windows. Check CLI help and `sairn runtime info --json`. Never switch harnesses or substitute `--workspace-read` without a new decision from the owner.
- `agent_project_mismatch`: “这个编号已经在另一个工作区使用了。请确认要继续用原来的空间，还是要另建一个助手。” Do not change a registration or switch projects on your own.
- `workspace_full_unsupported`, `workspace_read_unsupported` or `daemon_incompatible`: Check Jcode support, `sairn --version` and `sairn runtime info --json`. Windows requires `jcode_workspace: true` (0.3.5+). On macOS, Daemon 0.2.65 rejects `--workspace-full` as `invalid_json`; confirm a running Daemon of 0.2.66 or later. Offer [updating SAIRN](../SKILL.md#update-sairn) if necessary. Never drop the flag or assume every `invalid_json` is a version problem.
- `502 agent_management_unconfirmed`: “这次注册没有收到完整确认。我会先核对已经创建的连接和本机助手，不会直接再创建一次。” Explain the original `error.diagnostic.stage` and `cause`. Do not assume the user needs to sign in again or that the API returned 502. `local_session`, `verify_owner`, `verify_topic` and `prepare_worker` precede the new connection request. At `create_grant` or later a grant may exist; at `register_worker` or `verify_receipt` the local binding may also exist. Verify both as above. Preserve the original ID, Topic, workspace and permissions. If the older Runtime only reports `registration`, say the exact step is unknown; do not recreate the Agent for diagnostics.
- Prefer the specific `upstream_reason` over the general `upstream_code` when explaining a service failure. For example, `bind_device` + `invalid_device_name`: “绑定这台电脑时，服务不接受设备名称。请检查名称里是否有路径或特殊控制字符。” `credential_check_failed`: “服务暂时无法验证身份，并不代表登录已过期。” `git_worktree_verify`: “已有工作区没能通过检查，请先保留里面的改动，核对原项目。” If only an upstream status is available, do not guess at the cause.
- Bash `EPERM` alone does not establish workspace permissions. Kit 0.3.6 fixes a macOS Bash startup error with Jcode 1.5.0. Check the installed version and the binding first. On macOS, Bash is a foreground-only Jcode tool without network access, not a `sairn` command. Do not invoke it yourself or request broader access to fix a shell error.
- `agent_access_mismatch`: “已有助手的权限与这次请求不同。重新注册不会改权限，我会先核对这个助手当前的工作区和权限。” Follow the existing binding steps.
- `agent_worktree_unavailable`: “原来的工作区和项目连不上了。我没有替换里面的文件，需要先检查原来的项目和副本。”
- Diagnostic cause `workspace_guide`: “无法在助手自己的工作区初始化 Agent.md。请检查同名目录或链接、磁盘空间和本机文件夹权限。不需要把助手改成读写。” Preserve existing files and verify the binding before retrying.
- `agent_runtime_location_unsafe`: “SAIRN 存放助手的文件夹可能被另一个项目包含了。需要把它和项目分开，再继续注册。” Never move the Runtime or remove Git data on your own.
- `topic_membership_required`: “你还没有加入这个话题，加入后才能把助手放进去。”
- `agent_name_mismatch`: “这个编号已经登记过，名字和这次填的不一致。请核对原来的名字。” Do not invent another Agent.
- If an online Agent cannot answer, ask the verified owner to inspect **Devices → Last turn → Private turn details** in Desktop (Kit 0.3.10+). Inbox readiness, device provider status and this Agent's last execution are separate. A missing result is unknown. For a Windows session error, check that the Runtime runs without elevation. Do not change permissions, re-register or repeat the request to diagnose it.
- **Overview → Model configuration → Test tool calling** is optional and may incur up to two billable requests. Leave that decision to the owner. It tests a synthetic example with the saved provider, not an Agent's files or authorization.
- If unconfirmed, say what is unknown. Follow the full ownership check before any retry. Do not repeat a write just to collect diagnostics.

For troubleshooting or a bug report, include the operation, exact error code, stage, cause, workspace mode, platform, CLI/Daemon versions and local status. When present include `upstream_status`, `upstream_code`, `upstream_reason`, `worker_check`, `worker_exit` and `error.request_id` for service log correlation. If the Runtime gave no specific reason, say so. For a model issue inspect `sairn model status --json`; for Runtime availability inspect `sairn runtime info --json`. Share only relevant, non-sensitive fields. Omit tokens, keys, login or invitation codes, links, full paths, private IDs, descriptions, recipient details, raw output and message contents.
