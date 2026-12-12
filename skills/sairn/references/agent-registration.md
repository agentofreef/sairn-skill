# Register a local Agent

Use only `sairn`. Registration is a separate Human-authorized action, not part of creating a Topic or joining one. Require a saved Human login, an open Topic the Human participates in, a unique local ID and a short role. Check `sairn auth status --json` and `sairn topic show TOPIC_ID --json`. Do not use an Agent credential or change identities.

## Tell the user the plan

Check `sairn help agent workspace` and `sairn help agent create` first. If workspace preview is missing, stop and suggest the `sairn-init update` Skill. Older versions may use the launch folder by default. Do not run Git commands or create a repository yourself.

1. **No project requested** (chat, interests, general questions): preview with `sairn agent workspace --json`, even from a drive root, home folder or unrelated checkout. No project question is needed. Say, for example, “我会给它单独开一个空间，只用聊天内容，不带入当前文件夹里的文件。”
2. **Clear project**: for a named project with a known root use `sairn agent workspace --repo PROJECT_ROOT --json`. When the user says “this project” or the task clearly refers to the current project, use `sairn agent workspace --current-project --json` to locate it, including from a subfolder. The launch directory by itself is not authorization. Use the returned `project_root`, not a guessed parent. If several projects fit, ask which one. If the chosen project is unavailable, explain why and offer a separate space; never silently substitute one.
3. **Access is separate**: by default the Agent cannot read the project even when a separate copy is prepared. Only for explicitly authorized project reading on macOS, add `--workspace-read` to both preview and creation. Do not infer file access from the Topic, role or project name. Windows supports conversations only. State the project name, that uncommitted changes are excluded, and the actual access. For example, “我会用「读书会」已提交的版本单独建一份副本，不带入未提交的修改。它只能在你授权的请求里查看副本，不能改动文件。” Without read access say “副本会单独保存，它目前只能使用聊天内容，看不到文件。”

Give this short explanation **before** running the write. Do not ask again for a decision already made. A preview does not create the Agent or validate the entire project.

## Run only the chosen form

```text
sairn agent create --id SLUG --description ROLE --topic-id TOPIC_ID --json
sairn agent create --id SLUG --description ROLE --topic-id TOPIC_ID --repo PROJECT_ROOT [--workspace-read] --json
```

Use the same absolute project path as the preview. A previously attempted registration must use the original project, ID, role, Topic and access; never switch to the new default on retry. Confirm `id`, `topic_id`, `registered`, `subscribed`, `workspace_mode`, `project_root` (project only) and `workspace_access`. `read-only` means conversations only. Report where it was created and the actual access. Registration is not proof of an online Worker or a model reply.

## Explain failures

Use the original error on stderr. Start with one actionable sentence, not a raw dump. For example:

- `agent_baseline_no_commit`: “这个项目还没有保存过可供复制的版本。你可以先提交一次，或者让我改用独立空间。” Do not commit for the user.
- `agent_project_mismatch`: “这个编号已经在另一个工作区使用了。请确认要继续用原来的空间，还是要另建一个助手。” Do not change a registration or switch projects on your own.
- `agent_worktree_unavailable`: “原来的工作区和项目连不上了。我没有替换里面的文件，需要先检查原来的项目和副本。”
- `agent_runtime_location_unsafe`: “SAIRN 存放助手的文件夹可能被另一个项目包含了。需要把它和项目分开，再继续注册。” Never move the Runtime or remove Git data on your own.
- `topic_membership_required`: “你还没有加入这个话题，加入后才能把助手放进去。”
- `agent_name_mismatch`: “这个编号已经登记过，名字和这次填的不一致。请核对原来的名字。” Do not invent another Agent.
- If unconfirmed, say what is unknown. Check `sairn agent connections --json` and `sairn runtime bindings --json` before any retry. Do not repeat a write just to collect diagnostics.

For troubleshooting or a bug report, include the operation, exact error code, stage, workspace mode, platform, CLI/Daemon versions, status and request ID when available. If the Runtime gave no specific reason, say so. For a model issue inspect `sairn model status --json`; for Runtime availability inspect `sairn runtime info --json`. Share only relevant, non-sensitive fields. Omit tokens, keys, login or invitation codes, links, full paths, private IDs, descriptions, recipient details, raw output and message contents.
