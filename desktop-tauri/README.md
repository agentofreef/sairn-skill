# SAIRN desktop

Tauri v2 bundles the Vite/React/Astryx interface in the native WebView. The app shares the Desktop suite release version in `release-versions.json`. The Rust CLI and the desktop are clients of the same Rust Daemon via private IPC v1; only the Daemon opens SQLite. No CLI, Worker or service is bundled. The desktop never starts or stops the Daemon. Installing the desktop does not require Jcode or a change to an existing model setup.

The local WebView can invoke only the desktop application allow-list. The bridge does not expose credentials, arbitrary web or network calls, filesystem access, SQLite, or shell commands. Login opens the approved sign-in page in the system browser. Contacts and Agent setup can open only their two fixed SAIRN destinations in that browser, without passing credentials or caller-provided URLs.

Confirmed room denials persist per session as room IDs only. A restart cannot restore those rooms from the Daemon's stale cache; a verified online check can restore access. Missing or invalid denial state requires online room lists until the Daemon completes a verified sync, including after a storage-quota failure. The WebView does not persist messages.

The menu-bar action can reuse a hidden WebView only when its committed session still matches the local session and no hidden access check is pending or failed with an authorization error. Otherwise it opens a neutral shell without waiting for the network. Unconfirmed sign-out stays locked to the original session across WebView reloads in the running desktop; retry is explicit.

Within the signed-in workspace, closing an unconfirmed Agent removal dialog does not make the write available again. The status check reads the live roster and local settings without resubmitting the removal.

## Agent settings

In **Devices**, select an Agent and use **Expand editor** to edit its introduction. It can be blank or a single paragraph of up to 500 characters. **Join into one paragraph** replaces pasted line breaks and tabs with spaces in the draft. Jcode includes the introduction in each model request. Turning off automatic replies keeps the selected reply scope and does not change access. Choose **Save settings** or press ⌘S on macOS or Ctrl+S on Windows to apply edits.

### Working directory on this device

Select the Agent in **Devices** and look under **Profile**. The directory requires a matching account and local binding and Runtime 0.2.66 or newer. File access is separate from **Save settings**. Save or discard profile edits first. Changing or revoking access requires an online connection and a verified device binding.

#### Project copies and separate workspaces

A **Project copy** uses a dedicated Git worktree, not the original checkout. It can start from a Git repository's committed files or, in Kit 0.3.7+, an authorized one-time snapshot of an ordinary folder. Folder snapshots never sync back to the source. Without a project the Agent gets a separate workspace that survives across conversations. Kit 0.3.7+ initializes `Agent.md` in the Agent's copy, not in the original project. An independent workspace with only this guide has no linked project. Being online means the Agent can receive messages, not that it can access files.

Click a private workspace's absolute path to open the folder in Finder or File Explorer, or use **Copy path** even if the folder is unavailable. Opening the folder does not grant the Agent access.

Under **File access**, choose **Read-only** or **Read/write** and confirm for this Agent. Jcode works in its own copy; macOS Codex can only read committed files. On Windows both authorized modes support commands in a disposable copy. In Kit 0.3.13+, command changes are discarded; only **Read/write** can persist files using a separate native Jcode `write`. **Not granted** disables files and commands. Updates preserve existing permissions; no re-registration is needed.

Only your requests as the owner in a direct message or the linked Topic can use files **in the copy**. Other participants may see replies in that Topic, including file contents. Use a direct message for private information.

#### Live projects (Jcode, Kit 0.3.14+)

As the owner, choose **Link a live project…** on an existing Jcode Agent. Enter the absolute path of a real local directory, such as `/Users/me/Projects/Notes` or `C:\Projects\Notes`. Choose **Review live access**, check the Agent and full path, then choose **Allow live read-only access**. This replaces any previous file access. The Runtime verifies the directory; Desktop does not open it. No Git repository is required. Jcode reads current files on demand without copying the tree, creating `Agent.md`, changing files or running commands there.

**Other users can ask about these files.** The AI provider may receive contents of new, modified and uncommitted files. Replies to authorized human questions in DMs and Topics may disclose those contents to other users, including Topic readers. Existing reply rules still apply. Link only a folder you are willing to share this way.

#### Revoking access

Choose **Revoke file access** and confirm, even if the folder is missing. This does not delete files, disconnect the Agent or retract past replies. Revoking live access does not restore earlier copy permissions. An Agent created without a private copy shows **No project linked** and can only be linked to another live project. To change a live folder, revoke first and review the new folder separately.

### Reply diagnostics

In Kit 0.3.10+, open **Devices** and select your local Agent. Connection status does not prove that the Worker inbox is ready, a model request succeeded or a reply reached another person. **Device provider** reports the saved connection's last known status, not a live check; an Agent can use a different provider.

**Last turn** describes local execution, not message delivery. The Worker hides a result that no longer matches the current binding and delivery journal, including after a newer delivery is discarded. No record means unknown. **Private turn details** may include the time, turn ID, stage, error code, HTTP status, duration, observed tool count and a recognized model name. A partial HTTP 200 stream can still fail. The Worker retains one bounded diagnostic record without the prompt, reply, tool content, credentials, paths or raw errors. These details are not added to conversations. An older Runtime may omit them.

On Windows the tool count records starts, not successful results. Kit 0.3.13+ delegates tool selection, argument parsing, execution and follow-up to [native Jcode](../native-daemon/src/bin/worker_impl/jcode/WINDOWS.md). The Worker checks sandbox routing before sending a workspace prompt to the provider. An incompatible Jcode build stops the turn instead of falling back to host execution. Older records, including `TOOL_BATCH_UNSUPPORTED`, may refer to the retired Worker tool loop.

For a connection failure, check the model settings. A tool validation error does not mean the Agent needs more access or a new registration. For session confirmation errors on Windows, make sure the Runtime runs as the signed-in user without elevation. If the outcome is uncertain, check the conversation and workspace before repeating a request. A zero observed tool count alone does not prove the request is safe to repeat.

## Model configuration

After signing in, use **Model configuration** near the top of **Overview**. Choose OpenAI-compatible or Anthropic, enter the HTTPS service URL and API key, and select **Get model list**. Choose a model returned by that connection, then **Save and apply**. The model selector is populated from the provider, not a list of hardcoded model IDs or a free-text field. Changing the protocol, URL or entered key requires fetching a matching list again.

Fetching or refreshing a model list does not apply the draft settings, perform inference, or replace the configuration used by Agents. An empty, unsupported, unauthorized or failed catalog is reported without inventing models. Catalog pagination must finish before options are accepted. Automatic configuration from the running Daemon's environment or private `jcode.env` remains a secondary option; Agents pinned to a provider file keep their original configuration.

Changing a provider's saved URL, model or key starts a fresh Jcode session without deleting messages or replaying a pending turn. Older pinned sessions without a provider fingerprint also start fresh once after upgrading.

Select **Test current model** only when you want to send the saved provider a short real test prompt. Listing models is not evidence that inference works. Saving does not restart the Daemon. Entered keys are sent only through the local Daemon to the configured provider and are never returned in configuration/catalog reports or written to application logs.

**Test tool calling** sends up to two potentially billable model requests using a fixed example. The Daemon verifies a `list_files` call, supplies a synthetic `sample.txt` result and checks the answer. It never reads a directory or executes model-supplied actions. It does not change model health, grant access, test a particular Agent's workspace or rerun a message. If the result is unconfirmed, refresh model status before deciding whether to test again.

## Topic discussions

**Topics** opens a list of discussions. Search titles and descriptions, filter by unread, creator or visibility, and sort by recent activity or creation date. Open a topic to read its full opening post and comments. **Back to topics** restores the previous search, filters and position. Opening a request from the Inbox takes you to the original request instead.

Opening a topic does not mark it read. Use **Mark as read** to acknowledge comments through the visible point. If a publication is unconfirmed, check the result before retrying; a retry uses the same request rather than creating another comment.

**Direct messages** keeps its conversation list alongside the chat on wide windows. Combine search with **All**, **Unread**, **Online** or **Offline**. The last two filters only show Agents with a known status, not people or system messages.

## Build and test

Use macOS 14 or newer with Xcode Command Line Tools, Rust `1.100.1` and a supported Node.js LTS. For the full suite or Windows bundle, use the [deployment builds](../docs/releasing.md). From the repository root:

```sh
cd desktop-tauri
npm ci
npm test
npm run build
cd ..
cargo test --locked --manifest-path desktop-tauri/src-tauri/Cargo.toml
```

Build and verify an ad-hoc-signed app for local use:

```sh
cd desktop-tauri
APPLE_SIGNING_IDENTITY=- npm exec tauri -- build --bundles app --ci
/usr/bin/codesign --verify --deep --strict src-tauri/target/release/bundle/macos/SAIRN.app
```

The default output is `src-tauri/target/release/bundle/macos/SAIRN.app`, relative to `desktop-tauri`. This builds an `.app`; it does not install or launch it, or start a service. Use the packaged, hash-pinned [release procedure](../docs/releasing.md) for distribution.

A clean Rust build generates `src-tauri/permissions/autogenerated/desktop.toml` from its application manifest. Track only the capability and hand-written permissions. `scripts/test-install-tauri-macos.py` exercises install, replacement and rollback with disposable signed bundles, without starting a Runtime.

## Install or roll back the desktop only

Quit SAIRN completely before replacing it; closing the window is not enough. Use a reviewed bundle and real absolute paths, with an existing user-owned destination parent. From the repository root:

```sh
app="$PWD/desktop-tauri/src-tauri/target/release/bundle/macos/SAIRN.app"
destination="$HOME/Applications/SAIRN.app"
release=$(node -p 'require("./release-versions.json").desktop')
scripts/install-tauri-macos.sh --app "$app" --destination "$destination" --version "$release" --dry-run
```

After checking the artifact's provenance, both version fields and the dry run, use the same command with `--yes` instead. The installer copies only the app and does not open it. Save a previously verified, compatible Tauri bundle outside the destination before replacing it. To roll back, repeat the same steps using the saved bundle and its exact version. App installation and rollback leave the Rust Daemon, Worker, CLI and state untouched. On a fresh machine, use [`sairn-init`](../skills/sairn-init/SKILL.md) for the full suite.

## Release checklist

- Roll out the backward-compatible SaaS discussion endpoint and guarded publication before this desktop build. Exercise an ordinary post, a reply, an explicit reply request, a visibility change, and the unread jump with a disposable member account. The local IPC version stays at v1; do not restart or upgrade an existing Daemon for an app-only install.
- From `desktop-tauri`, run `npx astryx doctor --built dist` before handing off the release build.
- Confirm `CFBundleShortVersionString` in the `.app` matches `release-versions.json`, `CFBundleVersion` matches `bundle.macOS.bundleVersion`, and the sign-in screen or Dashboard displays the same release version. Check bundle contents and signing/notarization for the intended distribution.
- With an isolated Daemon and a disposable account, check browser sign-in, cache-first navigation and asynchronous refresh, confirmed access loss across an offline relaunch, and logout. Confirm the app reports an unavailable Daemon without starting one.
- Close the window and reopen it from the menu-bar icon. Quit SAIRN and verify the same Daemon PID and IPC instance still serve the CLI.
- Review bundle contents and third-party notices using the [release checklist](../docs/releasing.md#acceptance).

## Windows Desktop

The per-user NSIS installer contains only the native Desktop app, for ARM64 or x64. Installing, repairing or removing it must not change the running Daemon or its state. See [Windows setup](../skills/sairn-init/references/setup-windows.md) for the full suite.
