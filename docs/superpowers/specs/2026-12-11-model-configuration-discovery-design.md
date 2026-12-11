# Overview Model Configuration and Discovery

Approved by the user on 2026-12-11: "可以就这样，优化一下" following the proposed URL/key → list → select → save interaction.

## Intent

Make configuration easy to find and remove the requirement that a person already know a model identifier. A full Settings page can come later; it is explicitly out of scope now.

## Chosen approach

Reuse the existing local model configuration stack, but move its form inline into Overview, directly below the overview heading and before the existing summary/activity content. Rename the user-facing feature to **Model configuration / 模型配置**. Keep the current Astryx components, typography and responsive layout. Remove the duplicate Devices-only entry.

The primary flow is:

1. Choose OpenAI-compatible or Anthropic protocol.
2. Enter service URL and API key, or explicitly reuse the matching saved key.
3. Click **Get model list / 获取模型列表** (after success: **Refresh model list / 刷新模型列表**).
4. Select a returned model, with search when the list is long.
5. Click **Save and apply / 保存并应用**.

Getting a list does not save the draft connection or change the configuration used by Agents. The existing **Test current model / 测试当前模型** remains a separate explicit action; it may perform a real inference request. Listing success must not be described as inference success.

## Alternatives not chosen

- A new Settings page: deferred at the user's request.
- Moving/renaming the current free-text model field: fails the discovery-and-selection requirement.
- Browser-to-provider requests: would broaden the credential/network surface and bypass the existing local Daemon architecture. Reuse Desktop → private IPC → Daemon instead.

## Connection and catalog contract

Add Desktop IPC operation:

```text
{ op: "list_local_models", connection: { format: "openai" | "anthropic", base_url: string, key?: string } }
```

Map it to authenticated local `POST /local/v1/model/catalog`, with the connection object as JSON body. No model identifier is required for this request.

Success is a secret-free complete catalog:

```text
{ models: [{ id: string, name: string }] }
```

`name` falls back to `id` when the provider has no display name. Deduplicate by ID. Use the provider's returned IDs rather than a static model list. Model listing does not guarantee every returned model supports every Agent capability; the separate inference test remains honest about what it verifies.

OpenAI-compatible discovery uses the configured base URL's models endpoint with Bearer authentication. Anthropic discovery uses its models endpoint and the existing protocol-appropriate authentication/version headers. Follow supported `has_more` / `last_id` / `after_id` pagination until complete; never silently return only the first page or a partial success. Apply finite response/page/model/time bounds and reject malformed/repeated cursors. A gateway without a usable catalog gets an actionable error, not invented models or a hidden fallback to manual typing.

## Existing configuration and credentials

- Preserve automatic environment / `jcode.env` configuration as a secondary option; do not replace it merely by opening Overview.
- Blank API key may reuse the saved manual key only for the same protocol and normalized URL, matching the existing save rule. Do not reuse another endpoint's credentials.
- Retain existing private-file storage and URL/security policy. Do not add a new SDK, credential system, browser storage or dependency for discovery.
- Only explicit save applies a change. A failed discovery leaves the running configuration intact.
- Invalidate the draft catalog and selection whenever protocol, URL or entered key changes. A stale response from an old draft/session or unmounted panel must not install options for the new draft.
- Keep entered keys in transient component/request scope only. Never return them from Daemon/bridge projections, store them in general View state, or include them in logs/error bodies. Only send credentials to the configured service. Keep redirects/proxy behavior consistent with existing provider checks.

## Failure and UI states

Support initial/loading/refreshing/empty/unauthorized/unreachable/unsupported/malformed-result states. Before a complete matching catalog exists, model selection and manual save must be disabled. After fetching, preserve the current model only when its exact ID occurs in the new list; otherwise require an explicit selection. Do not pretend a missing saved model is newly discovered.

On success, save through the existing model settings path and show the effective saved model/status. Retain the working configuration during discovery errors and when switching away without saving. Keep bilingual copy, labels, keyboard access and focus behavior.

## Non-goals

No provider inference loop rewrite, SaaS proxy, per-Agent settings expansion, multiple simultaneous provider profiles, hardcoded capability catalog, standalone Settings navigation, Jcode distribution change, or changes to Topic B's design.

## Delivery boundaries

Work in the isolated sairn-skill implementation worktree. Do not alter dirty agent-social checkouts or the original Topic redesign worktree. Bump the Kit release line once from 0.2.59 to 0.2.60 for this implementation, but keep the public release pin at 0.2.59 until a separately authorized release is built/published. No push, merge, GitHub Release, R2 upload, or replacement of the user's running installation is included in the current request.

### Subsequent release authorization — 2026-12-12

The user subsequently authorized replacing the local installation and publishing Kit 0.2.60 to the repository, GitHub Releases and R2. Follow the existing manual release flow and preserve existing model settings; no real provider or inference calls are implied by publication.
