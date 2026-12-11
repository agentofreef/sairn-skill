# Overview Model Configuration Implementation Plan

> **For agentic workers:** Use the approved design and the task interfaces below. Follow test-driven development and keep authoring separate from the final fresh-context review. No publication or commits without the main session's explicit instruction.

**Goal:** Configure models from a prominent Overview section by fetching a provider catalog before selecting and applying a model.
**Architecture:** Preserve React/Astryx → Tauri's allowlisted Desktop bridge → private Daemon IPC → configured provider. Add read-only draft catalog discovery next to existing read/save/check, not a second configuration store.
**Tech Stack:** Existing TypeScript/React/Astryx and Rust/reqwest; no new runtime dependencies.
**Spec:** `docs/superpowers/specs/2026-12-11-model-configuration-discovery-design.md` (user approved).

## Global Constraints

- Keep B's Topic timeline and the existing Overview content/style.
- No separate Settings page; move the form inline below the Overview heading.
- Primary model selection must come from a complete catalog, not free-text identifiers.
- Both OpenAI-compatible and Anthropic; URL + API key work before any model is chosen.
- Discovery never persists settings, updates inference health, or performs inference.
- Preserve URL policy, secret-free projections/errors, owner-private persistence and existing key-reuse rule.
- No new dependencies, pushes, merges, releases, user credentials, or real provider/inference calls in verification.
- Work only in this implementation worktree; no writes to other sessions' working trees.

## Review Focus

- Key reuse across changed URL/protocol: never forward a previously saved secret to another endpoint.
- Multi-page/large/looping provider catalogs: complete success or a clear bounded failure, never silent truncation.
- URL/key/protocol/session changes during a list request: ignore stale options and preserve the current working configuration.
- List success versus inference success: do not mark a model connected or silently save it by listing.
- Saved automatic configuration, empty catalogs, missing saved IDs, keyboard selection and narrow Overview layout.

---

### Task 1: Daemon and Desktop bridge catalog discovery

**Own files:**
- `native-daemon/src/llm.rs`, `native-daemon/src/llm/tests.rs`
- `native-daemon/src/daemon.rs`, `native-daemon/src/daemon_integration_tests.rs`
- `desktop-tauri/src-tauri/src/bridge.rs`, `desktop-tauri/src-tauri/src/bridge/tests.rs`
- `desktop-tauri/src-tauri/src/client.rs`

**Interfaces:**
- Consumes connection `{format: "openai" | "anthropic", base_url: string, key?: string}`; no model is required.
- Produces `POST /local/v1/model/catalog` → `{models: [{id: string, name: string}]}`.
- Tauri operation `{op: "list_local_models", connection}` forwards this same contract.
- Failures use the existing structured IPC error channel with secret-free codes/messages.

- [x] Write and run failing tests for draft/no-model discovery, each authentication format, normalized endpoint/key reuse, explicit new key, no configuration/health mutation, redaction and session authorization.
- [x] Write and run failing tests for deduplicated models, display-name fallback, Anthropic pagination, repeated/missing cursor, bad/oversized data, partial-page failure, empty catalogs and deadlines. Pure parsing/pagination seams or existing local fixtures are preferred; do not weaken production HTTPS checks for tests.
- [x] Implement bounded model discovery in the existing llm/Store provider path. Reuse URL/auth helpers, avoid requiring `Credentials::provider()`'s model field, and preserve existing no-redirect behavior.
- [x] Extend Daemon route/body allowance and authenticated handler, and add bridge request/result projection and sufficient bounded IPC timeout.
- [x] Run focused tests RED→GREEN, then crate suites. Commands: `cargo test --locked --manifest-path native-daemon/Cargo.toml`; `cargo test --locked --manifest-path desktop-tauri/src-tauri/Cargo.toml`; use the existing shared Cargo cache via `CARGO_TARGET_DIR` set to the maintainer's existing private build cache.
- [x] Report changed files, tests and any decisions/deviations. Do not edit frontend files, versions, docs, or commit.

### Task 2: Overview configuration and model selection

**Own files:**
- `desktop-tauri/src/local-model.tsx`, `desktop-tauri/src/overview.tsx`, `desktop-tauri/src/directory.tsx`
- `desktop-tauri/src/model.ts`, `desktop-tauri/src/ipc.ts`, `desktop-tauri/src/state.ts`, `desktop-tauri/src/locale.ts`
- `desktop-tauri/src/desktop.css` only when existing layout props/tokens cannot express the required module
- `desktop-tauri/test/state.test.ts`, `desktop-tauri/test/ui.test.tsx` (add focused component tests if the existing framework supports them without another dependency)

**Interfaces:**
- Consumes Task 1's `list_local_models` request and `{models:[{id,name}]}` response; do not change it independently.
- Expose a typed connection/catalog boundary and a `Desktop.listModels(connection)` operation returning only projected catalog options (undefined/failure through existing notices). Do not put keys into `View`.
- Existing `Desktop.localModel()` read/save/check moves from Devices-only gating to Overview. Existing save format/persistence stays intact.

- [x] Install locked frontend dependencies and run existing tests for a clean baseline.
- [x] Write and run failing tests for Overview placement/renaming, removal of Devices-only entry and free-text model field, list-before-selection/save, draft-before-save, key redaction, stale session/draft response and explicit refresh.
- [x] Refactor the existing LocalModel form into an inline Overview section, retaining the current style and other Overview content. Use Astryx components and read the actual Select/Combobox props before using one. Keep automatic configuration secondary and current saved model readable.
- [x] Add explicit catalog fetch/refresh, loading/empty/error states and searchable selection from fetched IDs; invalidate on URL/protocol/key edits and after unmount/session changes. Save only a selected member of the current complete catalog. Discovery must not apply a config or clear the person's entered key prematurely.
- [x] Preserve separate explicit inference testing and warn about its real request. Keep bilingual copy and accessible labels/focus/responsive behavior.
- [x] Run focused tests RED→GREEN, full `npm test`, `npm run build` and `npx astryx doctor --built dist` in `desktop-tauri`. Use offline `21st check` if available; do not send repository files to an external review service.
- [x] Report changed files, tests and deviations. Do not edit Rust files, versions, docs, or commit.

### Task 3: Integrate, verify and document

**Own files:** version manifests/lockfiles, `README.md`, `desktop-tauri/README.md`, `skills/sairn-init/SKILL.md`, and this task's progress record.

- [x] Integrate both tasks without changing their shared API contract, run targeted failures through real parser/bridge boundaries, and fix any gaps with regression tests.
- [x] Bump `release-versions.json` to 0.2.60 and run `node scripts/sync-release-versions.mjs --write`; do not alter `release-pin.json` or publish anything.
- [x] Update docs and handoff copy to say Overview → Model configuration → URL/key → get models → select → save, with testing as a separate action.
- [x] Run all affected frontend and Rust suites, typechecked frontend build, formatting/version synchronization and Astryx doctor. Verify desktop/narrow UI with isolated fake IPC; no actual API keys, real inference or production writes.
- [x] Request one fresh-context review of the integrated change, address material findings with RED→GREEN, and rerun affected checks after edits.
- [x] Report actual completion, remaining limitations and unpublished state to the user. Keep worktree and pending changes intact; no unauthorized commit/push/release.

## Pre-flight interfaces

Task 1 and Task 2 share only the specified JSON catalog boundary; all files are disjoint. Task 3 owns version/docs and final integration. Existing `local_model`, `save_local_model`, `check_local_model` contracts remain available. No file or declaration named only by another task is needed before the contract can be implemented.

## Implementation outcome

Implemented in isolated branch `feat/model-configuration`, working version 0.2.60; public release pin unchanged at 0.2.59. No commits, push, merge, publication or installation change performed. Backend and frontend followed RED→GREEN. Fresh-context integrated review found no confirmed material defect. Browser verification used synthetic IPC only; no user key or real provider/inference request. Detailed test logs and progress are in `/tmp/sairn-model-configuration/` (local verification artifacts, not release assets).

## Release authorization — 2026-12-12

After implementation verification, the user explicitly requested replacement of the local installation, repository push, GitHub Release publication and R2 update. Release the verified implementation as Kit 0.2.60 using `docs/releasing.md`; the earlier no-publication restriction described only the implementation phase. Verify final packages on both download locations, accept upgrades, then publish the new Skill pin to `main`. Preserve the user's settings and model credentials during replacement.
