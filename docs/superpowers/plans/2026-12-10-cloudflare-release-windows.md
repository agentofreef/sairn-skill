# Cloudflare-first Windows updates Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `sairn-init` on Windows installs and updates the Agent Kit only from the Skill's own release pin. It downloads from `https://social.foundry-router.online/release/<version>/` with GitHub as the fallback, makes no GitHub API call, raises no Windows security prompt, and downloads Jcode only when the install has none.

**Architecture:** A new `release-pin.json` in the Skill is the only install input. A maintainer script writes it after `publish.sh` has uploaded the packages to R2.

The Windows Node updater builds its existing `plan` object from that pin instead of from GitHub's API. It tries each base URL in order, checking size and SHA-256, and copies the previous official `jcode.exe` into the new suite. For `--update`, it first refreshes the Skill and runs itself again.

Everything after the plan stays as it is: staging, the Desktop install, rollback, registry, `PATH` and receipts.

**Tech Stack:** Node.js ≥ 22.12 (CommonJS, `node:test`), Windows PowerShell 5.1 through the existing `ctx.ps`, `curl.exe`, and skills CLI 1.10.1 through npm's `npx-cli.js`.

**Spec:** `docs/superpowers/specs/2026-12-10-cloudflare-release-distribution-design.md`

## Scope

This plan covers the Windows Node client, the shared pin and the pin writer. It leaves two things alone:
- the macOS updater (`install-macos.sh`), which gets its own plan;
- the maintainer PowerShell path: `install-windows.ps1`, `windows-source.ps1`, `windows-attachment.ps1` and `windows-*-release.psd1`.

## Global Constraints

- **Download bases.** Use exactly these two, in this order:
  1. `https://social.foundry-router.online/release/<version>/`
  2. `https://github.com/agentofreef/sairn-skill/releases/download/runtime-v<version>/`

  Updaters never use `release/latest/`.
- **No GitHub API.** Client code makes no request to `api.github.com`.
- **No prompts.** Client code writes no `Zone.Identifier`, calls no `IAttachmentExecute`, and no step waits for a person to click.
- **Jcode source.** Jcode comes only from `https://github.com/1jehuang/jcode/releases/download/<tag>/<name>`, pinned in `jcode-release.json`, and only when the previous verified install has no official Jcode. The pins:
  - tag `v1.5.0`;
  - `jcode-windows-aarch64.exe`: 124368384 bytes, `ffa9a7f48389842ec6a3b6f8fa35ff638b7ca34207deef0c6a99ef012b245b0d`;
  - `jcode-windows-x86_64.exe`: 160230912 bytes, `05935d02a00282775f21f1132211bd034acea3d2740e7af43313ba456624f4d5`.
- **"already-current"** is reported only after a Skill refresh confirmed against `main`.
- **Unchanged behavior:**
  - a non-elevated interactive user session;
  - owner-only paths;
  - `PATH` and registry checks;
  - rollback;
  - no Daemon restart on a no-op.
- **Skills CLI:** `skills@1.10.1`.
- **Where to work.** Use the worktree `/Users/redeemer/sairn-skill.cloudflare-release`, on branch `feat/cloudflare-release` from `main`.
  - Never touch the uncommitted 0.2.53 changes in `/Users/redeemer/sairn-skill`.
  - Do not bump `release-versions.json`. The in-progress work already uses 0.2.53, and the bump happens when this branch is rebased onto it.
  - Commit locally. Pushing needs the user's OK.

## Review Focus

1. **The primary base answers 200 with the wrong bytes** (an HTML error page or a stale object). The size and hash check rejects it and the GitHub base is used. Tested in Task 3.
2. **`raw.githubusercontent.com` lags.** It may serve the previous pin for a few minutes after a release, so the remote version is older than the local one. That is `confirmed`, never `stale`. Tested in Task 7.
3. **`skills update` exits 0 but changed nothing** (wrong scope, the audit, a failed GitHub check) while `main` has a newer pin. The result is `skill-refresh-failed`: nothing is installed and the manual command is printed. Tested in Task 7.
4. **The re-run updater never refreshes again.** A `--skill-check=…` run never calls refresh. Tested in Task 7.
5. **A failed attempt leaves a partial file.** The next base starts with an empty destination. Tested in Task 3.

## File Structure

| File | Change | Responsibility |
| --- | --- | --- |
| `skills/sairn-init/scripts/release-pin.cjs` | create | Parse and validate the pin; base URL helpers. Used by the updater, the writer and the refresh check. |
| `skills/sairn-init/scripts/release-pin.json` | create | The pin (data). |
| `scripts/write-release-pin.mjs` | create | Maintainer: build, verify and write the pin. |
| `skills/sairn-init/scripts/skill-refresh.cjs` | create | Scope detection, `skills update`, the freshness probe and the stage-1 decision. |
| `skills/sairn-init/scripts/windows-release.cjs` | modify | Pinned plan, multi-base download, no attachment or zone code, Jcode carry-over. |
| `skills/sairn-init/scripts/install-windows.cjs` | modify | Wiring, outcomes, the two-stage `--update`, no source fallback. |
| `skills/sairn-init/scripts/windows-build.cjs` | modify | Drop `buildSource` and the helpers only it uses. |
| `skills/sairn-init/scripts/jcode-release.json` | modify | Add `size` to the Windows targets. |
| `scripts/test-release-pin.cjs`, `scripts/test-write-release-pin.mjs`, `scripts/test-skill-refresh.cjs` | create | Tests. |
| `scripts/test-windows-release.cjs`, `scripts/test-windows-update.cjs`, `scripts/test-windows-build.cjs` | modify | Tests. |
| `skills/sairn-init/SKILL.md`, `references/setup-windows.md`, `references/runtime-releases.md`, `README.md`, `docs/releasing.md` | modify | Docs. |

---

### Task 1: Release pin format

**Files:**
- Create: `skills/sairn-init/scripts/release-pin.cjs`
- Test: `scripts/test-release-pin.cjs`

**Interfaces:**
- Produces:
  - `parsePin(value: unknown): Pin` returns a deep-frozen copy, or throws `Error('Invalid release pin: <reason>')`.
  - `readPin(file = join(__dirname, 'release-pin.json')): Pin`
  - `releaseBases(version: string): [string, string]` returns the two bases in Global Constraints.
  - `assetUrls(pin: Pin, name: string): string[]` is `pin.bases.map(base => base + name)`.
  - `expectedAssetNames(target: string): { runtime: string, desktop: string }`:
    - `windows-<arch>`: `sairn-runtime-windows-<arch>.zip` and `sairn-desktop-windows-<arch>.exe`
    - `macos-<arch>`: `sairn-runtime-macos-<arch>.tar.gz` and `sairn-desktop-macos-<arch>.zip`
  - The `Pin` JSON shape:
    ```json
    { "schema": 1, "version": "0.2.52",
      "bases": ["https://social.foundry-router.online/release/0.2.52/",
                "https://github.com/agentofreef/sairn-skill/releases/download/runtime-v0.2.52/"],
      "macosTeamId": null,
      "targets": {
        "windows-arm64": { "fresh": false,
          "runtime": { "name": "sairn-runtime-windows-arm64.zip", "size": 1, "sha256": "<hex>", "signerSha256": "<hex, optional>" },
          "desktop": { "name": "sairn-desktop-windows-arm64.exe", "size": 1, "sha256": "<hex>", "signerSha256": "<optional>",
                       "uninstallKey": "SAIRN", "appSha256": "<hex>", "uninstallerSha256": "<hex>", "noticeSha256": "<hex>",
                       "appSignerSha256": "<optional>", "uninstallerSignerSha256": "<optional>" } },
        "macos-arm64": { "fresh": false, "runtime": { "name": "…", "size": 1, "sha256": "…" }, "desktop": { "name": "…", "size": 1, "sha256": "…" } } } }
    ```
    The targets are `windows-arm64`, `windows-x64`, `macos-arm64` and `macos-x64`.

- [ ] **Step 1: Create the worktree and copy in the spec and this plan.** All later paths are relative to the worktree.
```bash
git -C /Users/redeemer/sairn-skill worktree add /Users/redeemer/sairn-skill.cloudflare-release -b feat/cloudflare-release main
mkdir -p /Users/redeemer/sairn-skill.cloudflare-release/docs/superpowers/specs /Users/redeemer/sairn-skill.cloudflare-release/docs/superpowers/plans
cp /Users/redeemer/sairn-skill/docs/superpowers/specs/2026-12-10-cloudflare-release-distribution-design.md /Users/redeemer/sairn-skill.cloudflare-release/docs/superpowers/specs/
cp /Users/redeemer/sairn-skill/docs/superpowers/plans/2026-12-10-cloudflare-release-windows.md /Users/redeemer/sairn-skill.cloudflare-release/docs/superpowers/plans/
```

- [ ] **Step 2: Run the baseline tests.**

Run: `node --test scripts/test-windows-install.cjs scripts/test-windows-build.cjs scripts/test-windows-release.cjs scripts/test-windows-update.cjs`

Expected: all pass. Record any failure that already exists before changing code.

- [ ] **Step 3: Write the failing tests** in `scripts/test-release-pin.cjs`:
  - `accepts a complete pin and builds asset URLs`: `assetUrls(pin, 'sairn-runtime-windows-arm64.zip')` deep-equals the two bases plus the name, and `Object.isFrozen(pin.targets)` is true.
  - `rejects anything but the two fixed bases`: each of these throws `/Invalid release pin/`:
    - the two bases swapped;
    - only the Cloudflare base;
    - a `…/release/latest/` base;
    - an `http://` base.
  - `rejects unstable versions and other schemas`: version `0.2.52-rc.1`; `schema: 2`.
  - `rejects unsafe or mismatched asset names`: `../x.zip`; `sairn-runtime-windows-x64.zip` under `windows-arm64`.
  - `rejects bad sizes, digests and flags`: size `0`; size `268435457`; a SHA-256 in uppercase or 63 characters long; `fresh: "yes"`.
  - `requires the Windows Desktop receipt hashes`: `appSha256` missing; `uninstallKey: "Other"`.
  - `rejects unknown targets and fields`: target `linux-x64`; a top-level `latest`.

- [ ] **Step 4: Run the tests and confirm they fail.**

Run: `node --test scripts/test-release-pin.cjs`

Expected: FAIL (`Cannot find module`).

- [ ] **Step 5: Implement `release-pin.cjs`** with the exports above.
  - SHA-256: `/^[0-9a-f]{64}$/`.
  - Version: the stable SemVer regex used in `windows-release.cjs`.
  - Size: a safe integer from 1 to 268435456.
  - Unknown keys are rejected.

- [ ] **Step 6: Run the tests.** Expected: PASS.

- [ ] **Step 7: Commit.**
```bash
git add skills/sairn-init/scripts/release-pin.cjs scripts/test-release-pin.cjs docs/superpowers
git commit -m "feat(setup): add the Skill release pin format"
```

### Task 2: Pin writer and the 0.2.52 pin

**Files:**
- Create: `scripts/write-release-pin.mjs`, `skills/sairn-init/scripts/release-pin.json`
- Test: `scripts/test-write-release-pin.mjs`

**Interfaces:**
- Consumes `parsePin`, `releaseBases` and `expectedAssetNames` from Task 1. Load them with `createRequire`.
- Produces:
  - `export async function buildPin({ version, dir, previous = null, fetchBytes }): Promise<Pin>`, where `fetchBytes(url): Promise<Buffer>`.
  - The CLI `node scripts/write-release-pin.mjs <version> <dir>`. It writes `skills/sairn-init/scripts/release-pin.json` as `JSON.stringify(pin, null, 2) + '\n'`, but only if `buildPin` resolves. Otherwise it exits 1 with the error. It uses the global `fetch` for `fetchBytes`, and passes the current pin, if any, as `previous`.
- Rules:
  - **Assets.** All eight asset names (four targets, runtime plus desktop) must exist in `dir`.
  - **Windows fields from `dir/sairn-release.json`.** The Windows Desktop receipt fields come from `windows.<arch>.Desktop.{UninstallKey, AppSha256, UninstallerSha256, NoticeSha256}`, plus the optional `SignerSha256`, `AppSignerSha256` and `UninstallerSignerSha256`. The optional Runtime signer comes from `windows.<arch>.Runtime.SignerSha256`.
  - **macOS team ID.** `macosTeamId` comes from `macos_team_id`, or is `null`.
  - **Fresh flags.** `fresh` is copied per target from `previous`; the default is `false`.
  - **Verification.** Every asset is fetched from every base and must match its size and SHA-256. On any mismatch, reject and list every mismatching URL.

- [ ] **Step 1: Write the failing tests** with `node:test`. Use a temporary directory of 1–3 byte fake assets plus a matching `sairn-release.json`, and an in-memory `fetchBytes`:
  - `writes sizes, digests, bases and receipt hashes`: `pin.targets['windows-arm64'].desktop.appSha256` equals the manifest's `AppSha256`, and `pin.bases` deep-equals `releaseBases('9.9.9')`.
  - `keeps fresh flags from the previous pin`: a previous `windows-arm64.fresh: true` stays `true`; every other target is `false`.
  - `refuses when a base serves different bytes`: `fetchBytes` returns other bytes for one asset's GitHub URL. The call rejects with a message containing that URL.
  - `refuses when an asset is missing from the directory`.

- [ ] **Step 2: Run the tests and confirm they fail.**

Run: `node --test scripts/test-write-release-pin.mjs`

Expected: FAIL.

- [ ] **Step 3: Implement `buildPin` and the CLI.**

- [ ] **Step 4: Run the tests.** Expected: PASS.

- [ ] **Step 5: Write the real pin** from the verified 0.2.52 files:

Run: `node scripts/write-release-pin.mjs 0.2.52 /tmp/sairn-release-0.2.52`

If that directory is gone, download it again into a new directory with `gh release download runtime-v0.2.52 --repo agentofreef/sairn-skill --dir <dir>`. Check it against the release digests before using it.

Expected:
- the file is written;
- `node -e "require('./skills/sairn-init/scripts/release-pin.cjs').readPin()"` exits 0;
- every target has `fresh: false`.

- [ ] **Step 6: Commit.**
```bash
git add scripts/write-release-pin.mjs scripts/test-write-release-pin.mjs skills/sairn-init/scripts/release-pin.json
git commit -m "feat(release): write the release pin from verified packages"
```

### Task 3: Download Windows packages from the pin

**Files:**
- Modify: `skills/sairn-init/scripts/windows-release.cjs`, `skills/sairn-init/scripts/jcode-release.json`
- Test: `scripts/test-windows-release.cjs`

**Interfaces:**
- Consumes `readPin` and `assetUrls` from Task 1.
- Produces, in `windows-release.cjs`:
  - `pinnedRelease(ctx, pin = readPin())` returns `{ version, tag, notes, fresh, plan: () => Plan }`, where:
    - `tag` is `runtime-v<version>`;
    - `notes` is `https://github.com/agentofreef/sairn-skill/releases/tag/runtime-v<version>`.

    When the target is missing it throws `rejected('No Windows <arch> package in this Skill release pin.')`.
  - `releasePlan(ctx, pin = readPin()): Plan` is used for fresh setup. Unless `fresh === true`, it throws `rejected('Fresh setup is not enabled for Windows <arch> in this release pin; native acceptance is pending.')`.
  - `Plan = { arch, version, tag, assets: [runtime, desktop], jcode, desktopPins }`:
    - Each asset is `{ name, urls: string[], size, sha256, signerSha256? }`.
    - `jcode` is `{ tag, name, urls: ['https://github.com/1jehuang/jcode/releases/download/<tag>/<name>'], size, sha256, binarySha256 }`.
    - `desktopPins` keeps today's PascalCase shape from `desktopReceiptPins()`.
  - `download(ctx, asset, destination, seconds = 300)` tries `asset.urls` in order.
  - The existing `curl(ctx, args, timeout)` becomes an export, for Task 7.
- Remove:
  - `latestApi`, `latestRelease`, `latestReleasePlan`, `readReleaseManifest`;
  - `advertisedAsset`, `publishedAsset`, `publishedRelease`, `isPublished`, `publishedJcode`;
  - `readPins` and the `.psd1` version of `releasePlan`;
  - every single `url` built from `releasePage`.
- `jcode-release.json`: add `"size": 124368384` to `windows-arm64` and `"size": 160230912` to `windows-x64`. `upstreamJcodePin` returns `{ tag, name, urls, size, sha256, binarySha256 }` and requires `size` for Windows targets.

- [ ] **Step 1: Rework the test fixture** in `scripts/test-windows-release.cjs`. Build plans from a pin defined inside the test, with both bases, and make every `curl.exe` call `assert.doesNotMatch(url, /api\.github\.com/)`.

  Remove these API- and `.psd1`-driven tests:
  - `only an HTTP 404 from the fixed endpoint means no latest release`
  - `Latest must denote an exact published stable Runtime tag`
  - `an upstream Jcode metadata lookup error is distinct from an unusable candidate`
  - `unavailable and malformed contracts fail before any network access`
  - `require published stable metadata and exactly one matching tagged asset with a digest`
  - `missing public metadata retains the intended stable version for source alignment`

  Add:
  - `pinnedRelease builds every URL from the pin bases`: the runtime asset's `urls` are `…/release/0.2.43/sairn-runtime-windows-arm64.zip`, then `…/runtime-v0.2.43/sairn-runtime-windows-arm64.zip`.
  - `falls back to GitHub when the primary serves wrong bytes`: the primary exits 0 with other bytes. The recorded downloads are `[primary, github]`, and the staged file's hash equals the pin.
  - `falls back when the primary is unreachable`: curl exits 7 on the primary.
  - `removes a partial file before the next location`: the first attempt writes bytes and exits 28. The fixture asserts `!files.has(destination)` when the second attempt starts.
  - `rejects when no location serves the pinned bytes`: the error matches `/Could not download sairn-runtime-windows-arm64\.zip from any release location/` and names both URLs.
  - `fresh setup requires an enabled target`: `fresh: false` makes `releasePlan` throw `/Fresh setup is not enabled for Windows arm64/`. A missing target makes `pinnedRelease` throw `/No Windows arm64 package/`.

  Keep `upstream Jcode assets fail closed…`, adjusted for the required `size`.

- [ ] **Step 2: Run the tests and confirm the new ones fail.**

Run: `node --test scripts/test-windows-release.cjs`

Expected: the new tests FAIL.

- [ ] **Step 3: Implement the interfaces above.** In `download`:
  - Before each attempt, remove any leftover destination with `fs.rmSync(destination, { force: true })`. It lives inside the private stage that `ctx.checkPath` already verified.
  - Pass `--max-filesize <size>` and `--write-out %{size_download}` on each attempt.
  - Collect `"<url>: <reason>"` for each failure.

- [ ] **Step 4: Run the tests.**

Expected: PASS. The attachment tests are left for Task 4.

- [ ] **Step 5: Commit.**
```bash
git add skills/sairn-init/scripts/windows-release.cjs skills/sairn-init/scripts/jcode-release.json scripts/test-windows-release.cjs
git commit -m "feat(setup): download Windows packages from the release pin"
```

### Task 4: No Windows attachment prompts or zone marks

**Files:**
- Modify: `skills/sairn-init/scripts/windows-release.cjs`
- Test: `scripts/test-windows-release.cjs`

**Interfaces:**
- Remove `markZone`, `requireZone`, `confirmAttachment`, `checkAttachment` and `confirmDownloadedFile`, and every call to them.
- `installNsis` no longer includes `requireZone`.
- `download` is now fetch, size check and SHA-256 check only.

- [ ] **Step 1: Replace a test.** Replace `hash-only pins still require attachment checks and every installed Desktop hash` with `staging runs no attachment check or zone write and verifies every hash`:
  - Across `stageRelease` and `installDesktop`, no `ctx.ps` command matches `/Zone\.Identifier|IAttachmentExecute|CheckPolicy/`.
  - Every staged executable's hash is still checked.

  Also drop the fixture's `CheckPolicy()` branch, the `blockAttachment`, `removeZone` and `changeAttachment` faults, and their table rows.

- [ ] **Step 2: Run the tests and confirm they fail.**

Run: `node --test scripts/test-windows-release.cjs`

Expected: FAIL, because zone and attachment commands are still issued.

- [ ] **Step 3: Delete the functions and calls listed above.**

- [ ] **Step 4: Run the tests.** Expected: PASS.

- [ ] **Step 5: Commit.**
```bash
git add skills/sairn-init/scripts/windows-release.cjs scripts/test-windows-release.cjs
git commit -m "fix(setup): stop Windows attachment prompts during staging"
```

### Task 5: Download Jcode only when the install has no official Jcode

**Files:**
- Modify: `skills/sairn-init/scripts/windows-release.cjs`
- Test: `scripts/test-windows-release.cjs`

**Interfaces:**
- Produces `stageRelease(ctx, plan, { jcode } = {})`. The optional `jcode` is `{ file, sha256, tag, versionOutput }`, the official Jcode from the previous verified install. It returns today's candidate: `{ version, releaseTag, bin, jcodeVersion, jcodeTag, jcodeSha256, desktopInstaller, desktopPins }`.
- Rules:
  - **With `jcode`:**
    - copy it with `fs.copyFileSync(jcode.file, <staged bin>\jcode.exe)`;
    - require `ctx.hash(copy) === jcode.sha256` and `ctx.assertNative`;
    - use `jcode.tag` and `jcode.versionOutput`;
    - request no Jcode URL.
  - **Without it:**
    - `download(ctx, plan.jcode, …)`, then `assertNative`;
    - run `jcode.exe --no-update --no-selfdev --version` through the existing `ctx.run`;
    - require `upstreamJcodeVersion(output, plan.jcode.tag)`;
    - record that output as `jcodeVersion`.

- [ ] **Step 1: Write the failing tests:**
  - `reuses the previous official Jcode without downloading it`:
    - no recorded download URL contains `1jehuang/jcode`;
    - the staged `jcode.exe` bytes equal the previous file;
    - `candidate.jcodeVersion` equals the previous `versionOutput`.
  - `refuses a previous Jcode whose bytes changed`: a SHA-256 mismatch throws `/Jcode does not match/`.
  - `downloads the pinned Jcode once when none is available`:
    - there is exactly one Jcode download, from `https://github.com/1jehuang/jcode/releases/download/v1.5.0/jcode-windows-aarch64.exe`;
    - `candidate.jcodeVersion` is the probed `jcode v1.5.0 (…)`;
    - a probe that prints `jcode v1.4.0-sairn.1` rejects.

- [ ] **Step 2: Run the tests and confirm they fail.**

Run: `node --test scripts/test-windows-release.cjs`

Expected: FAIL.

- [ ] **Step 3: Implement.**

- [ ] **Step 4: Run the tests.** Expected: PASS.

- [ ] **Step 5: Commit.**
```bash
git add skills/sairn-init/scripts/windows-release.cjs scripts/test-windows-release.cjs
git commit -m "feat(setup): keep the installed official Jcode across Windows updates"
```

### Task 6: Connect the Windows installer to the pin; remove source builds

**Files:**
- Modify: `skills/sairn-init/scripts/install-windows.cjs`, `skills/sairn-init/scripts/windows-build.cjs`
- Test: `scripts/test-windows-update.cjs`, `scripts/test-windows-build.cjs`

**Interfaces:**
- Consumes `pinnedRelease`, `releasePlan` and `stageRelease(ctx, plan, { jcode })` from Tasks 3–5.
- Produces `update(ctx, release, build, initial, userPath, { freshness = 'unconfirmed' } = {})`, where `freshness` is `'confirmed'` or `'unconfirmed'`.
  - The result has today's fields plus `SkillRefresh: freshness`.
  - Outcomes:

    | Installed version vs. pin | `UpdateCheck` |
    | --- | --- |
    | equal, `confirmed` | `'already-current'` |
    | equal, `unconfirmed` | `'current-unconfirmed'` |
    | newer | `'installed-newer'` |
    | older | `'updated'` (legacy: `'installed-from-release'`) |

  - `stageVerifiedRelease(ctx, release, plan, options)` passes `options` on to `stageRelease`.
  - When `previous?.jcodeTag` is set, pass `{ jcode: { file: join(ctx.binDir, 'jcode.exe'), sha256: previous.sha256['jcode.exe'], tag: previous.jcodeTag, versionOutput: previous.jcodeVersion } }`.
- Remove from `install-windows.cjs`:
  - the source branch of `update()` that follows `rejectedRelease`;
  - `update()`'s `no-release` branch, because a pin always names a version;
  - `approvedSource`, `verifySourceCandidate` and `sourceReceipt` (keep `verifyReceipt` for reading an existing `local-build.json` as `previous`);
  - in `install()`: the `buildSource` path (no candidate now means `throw releaseOnlyError(...)`) and the branch that reused an existing source build. An existing `local-build.json` is refused, as it already is with `--release-only`;
  - `source` from `ctx.plan`, and the `Source` and `SourceCommit` preview fields.
- Remove from `windows-build.cjs`: `buildSource` and the helpers only it uses (`buildEnv`, `checkout`, `msvc`, `portableClang`, `compiler`, `stagedFile`, `cargoBase`), plus the imports that become unused. Export `{ ensureRuntimeTools }`.
- `--install` and `--install --release-only` both mean release-only.

- [ ] **Step 1: Update the tests.**

  In `scripts/test-windows-update.cjs`, rename the fake release's `latestRelease` to `pinnedRelease`, and make `stageRelease(_, plan, options)` record `options`. Then add:
  - `carries the previous official Jcode into the update`: `options.jcode` deep-equals `{ file: <binDir>\\jcode.exe, sha256: <receipt hash>, tag: 'v1.5.0', versionOutput: <receipt version> }`.
  - `a legacy portable upgrade downloads Jcode`: with no `previous`, `options.jcode` is `undefined`.
  - `reports already-current only after a confirmed refresh`. With the same version:
    - `freshness: 'unconfirmed'` gives `UpdateCheck: 'current-unconfirmed'` and leaves the Daemon untouched;
    - `'confirmed'` gives `'already-current'`.

  Convert these source-fallback tests:
  - `a rejected signed payload falls back only after the previous stopped suite was verified`
  - `an ordinary Jcode version probe exit rejects the signed candidate before cutover and allows source`
  - `rolls back the failed candidate Desktop with no HWND before attempting source on the restored running suite`
  - `an incomplete newer release with source disabled stops without mutation`
  - `rechecks the approved registry immediately before cutover after a source build`

  Each should now assert that the release failure is reported and the previous suite is restored as today. Remove `buildSource` from the fake build, so any call fails the test.

  In `scripts/test-windows-build.cjs`, delete the `buildSource` tests.

- [ ] **Step 2: Run the tests and confirm they fail.**

Run: `node --test scripts/test-windows-update.cjs scripts/test-windows-build.cjs`

Expected: FAIL.

- [ ] **Step 3: Implement the wiring and the deletions.**

- [ ] **Step 4: Run the full Windows suite and check for leftovers.**

Run: `node --test scripts/test-windows-install.cjs scripts/test-windows-build.cjs scripts/test-windows-release.cjs scripts/test-windows-update.cjs`, then `grep -n "api.github.com\|buildSource\|approvedSource\|IAttachmentExecute" skills/sairn-init/scripts/*.cjs`

Expected: the tests PASS and `grep` prints nothing.

- [ ] **Step 5: Commit.**
```bash
git add skills/sairn-init/scripts/install-windows.cjs skills/sairn-init/scripts/windows-build.cjs scripts/test-windows-update.cjs scripts/test-windows-build.cjs
git commit -m "refactor(setup): install Windows updates only from the release pin"
```

### Task 7: Refresh the Skill before updating

**Files:**
- Create: `skills/sairn-init/scripts/skill-refresh.cjs`
- Modify: `skills/sairn-init/scripts/install-windows.cjs` (`main`)
- Test: `scripts/test-skill-refresh.cjs`

**Interfaces:**
- Consumes:
  - `readPin` and `parsePin` from Task 1;
  - `curl` from Task 3;
  - `update(..., { freshness })` from Task 6.
- Produces, in `skill-refresh.cjs`:
  - **`skillScope(scriptDir: string, exists = fs.existsSync): { flag: '--project' | '--global', cwd: string }`.** If an ancestor of `scriptDir` contains `skills-lock.json`, return `--project` with the nearest such directory. Otherwise return `--global` with `os.homedir()`.
  - **`refreshSkill(ctx, scope): { ok: boolean, detail: string }`.** Runs:
    ```js
    ctx.run(process.execPath,
      [`${dirname(process.execPath)}\\node_modules\\npm\\bin\\npx-cli.js`,
       '--yes', 'skills@1.10.1', 'update', 'sairn', 'sairn-init', scope.flag, '-y'],
      { cwd: scope.cwd, timeout: 180_000, allowFailure: true, env })
    ```
    `env` is `ctx.env` plus any of `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY`, in either case, that are present in `process.env`. If `npx-cli.js` is missing, it returns `{ ok: false, detail: 'npm npx-cli.js not found' }`.
  - **`probeFreshness(ctx, localVersion): { state: 'confirmed' | 'stale' | 'unconfirmed', remoteVersion: string | null }`.**
    - It GETs `https://raw.githubusercontent.com/agentofreef/sairn-skill/main/skills/sairn-init/scripts/release-pin.json` through `curl` with `--max-filesize 65536 --max-time 30`, then calls `parsePin`.
    - A newer remote is `stale`; an equal or older remote is `confirmed`; any failure is `unconfirmed`.
  - **`updateStage1(ctx, { scriptDir, refresh = refreshSkill, probe = probeFreshness, localPin = readPin }): { report } | { reexec: 'confirmed' | 'unconfirmed' }`.**
    - Order: refresh, then read the local pin again from disk, then probe.
    - A `stale` result returns `report = { Status: 'skill-refresh-failed', LocalPinVersion, RemoteVersion, Command: 'npx.cmd skills update sairn sairn-init <flag> -y', Detail }`.
- Produces, in `install-windows.cjs`: `parseArgs(args)`. It returns `{ mode: 'update', stage: 1 }`, `{ mode: 'update', stage: 2, freshness }`, `{ mode: 'install' }` or `{ mode: 'preview' }`, and throws a usage error for anything else, including any other `--skill-check` value.
  - **Stage 1 (`--update`):** run `host()`, then `updateStage1`. On `reexec`, run `spawnSync(process.execPath, [__filename, '--update', '--skill-check=<state>'], { stdio: 'inherit' })` and exit with its status.
  - **Stage 2 (`--update --skill-check=confirmed|unconfirmed`):** run today's update path with `{ freshness }`, and never refresh.

- [ ] **Step 1: Write the failing tests** in `scripts/test-skill-refresh.cjs`:
  - `detects project and global scope`:
    - with `C:\\proj\\skills-lock.json` present, `C:\\proj\\.agents\\skills\\sairn-init\\scripts` gives `{ flag: '--project', cwd: 'C:\\proj' }`;
    - without it, the result is `--global`.
  - `runs the pinned skills CLI without prompting`: the recorded args end with `['skills@1.10.1', 'update', 'sairn', 'sairn-init', '--global', '-y']`.
  - `treats an older remote pin as confirmed` (Review Focus 2), and `treats a newer remote pin as stale`.
  - `an unreachable or malformed remote pin is unconfirmed`.
  - `a successful but ineffective refresh is reported, not installed` (Review Focus 3): refresh returns `{ ok: true }`, the local pin stays `0.2.52` and the remote is `0.2.53`. Then `report.Status === 'skill-refresh-failed'` and there is no `reexec`.
  - `the re-run never refreshes again` (Review Focus 4): `parseArgs(['--update', '--skill-check=confirmed'])` returns stage 2 with `freshness: 'confirmed'`, and `parseArgs(['--update', '--skill-check=stale'])` throws.

- [ ] **Step 2: Run the tests and confirm they fail.**

Run: `node --test scripts/test-skill-refresh.cjs`

Expected: FAIL.

- [ ] **Step 3: Implement `skill-refresh.cjs`, `parseArgs` and the `main` changes.**

- [ ] **Step 4: Run all the Windows tests.**

Run: `node --test scripts/test-skill-refresh.cjs scripts/test-windows-install.cjs scripts/test-windows-build.cjs scripts/test-windows-release.cjs scripts/test-windows-update.cjs`

Expected: PASS.

- [ ] **Step 5: Commit.**
```bash
git add skills/sairn-init/scripts/skill-refresh.cjs skills/sairn-init/scripts/install-windows.cjs scripts/test-skill-refresh.cjs
git commit -m "feat(setup): refresh the Skill before a Windows update"
```

### Task 8: Docs

**Files:**
- Modify: `skills/sairn-init/SKILL.md` (Update Agent Kit), `skills/sairn-init/references/setup-windows.md`, `skills/sairn-init/references/runtime-releases.md`, `README.md` (Upgrade Agent Kit), `docs/releasing.md`

This task changes only the Windows wording. Leave the macOS text alone until the macOS plan.

What the docs must state:
- **`SKILL.md` and `setup-windows.md`:**
  - The update refreshes the Skills itself; the agent does not run `npx skills update` first.
  - Report each outcome by name: `already-current`, `current-unconfirmed`, `installed-newer`, `updated`, `installed-from-release` and `skill-refresh-failed`. For `skill-refresh-failed`, print the command.
  - Packages come from `https://social.foundry-router.online/release/<version>/`, then GitHub. There is no GitHub API call.
  - No Windows security prompt is expected. Never bypass Defender, SmartScreen or device policy.
  - Jcode is downloaded once, from its official GitHub release, when the install has none. Updates keep the installed official Jcode.
- **`runtime-releases.md`:** `release-pin.json` is the single source, and each target's `fresh` flag gates fresh setup.
- **`docs/releasing.md`:** the release order:
  1. Build.
  2. Run `agent-social/deploy/release-worker/publish.sh <version> <dir>`.
  3. Publish the GitHub Release.
  4. Run `node scripts/write-release-pin.mjs <version> <dir>` on a candidate branch.
  5. Run acceptance on the Parallels VMs. They install the Skills with `npx.cmd skills add https://github.com/agentofreef/sairn-skill/tree/<branch>`.
  6. Set `fresh: true` for each accepted target.
  7. Merge to `main`, which is the release.

  It should also note that x64 targets need hardware that is not Apple Silicon.

- [ ] **Step 1: Edit the docs.**

- [ ] **Step 2: Check for leftover claims.**

Run: `grep -n "No Skill refresh is needed\|api.github.com\|attachment approval\|respects any OS approval" skills/sairn-init/SKILL.md skills/sairn-init/references/setup-windows.md README.md`

Expected: no match describes the Windows path.

- [ ] **Step 3: Commit.**
```bash
git add skills/sairn-init/SKILL.md skills/sairn-init/references README.md docs/releasing.md
git commit -m "docs: describe pinned Windows updates from the SAIRN release site"
```

### Task 9: Verify, and accept on Windows ARM64

**Files:**
- Modify: `skills/sairn-init/scripts/release-pin.json` (only `windows-arm64.fresh`, after acceptance)

- [ ] **Step 1: Run the full suite on the Mac.**

Run: `node --test scripts/test-release-pin.cjs scripts/test-write-release-pin.mjs scripts/test-skill-refresh.cjs scripts/test-windows-install.cjs scripts/test-windows-build.cjs scripts/test-windows-release.cjs scripts/test-windows-update.cjs`

Expected: PASS.

- [ ] **Step 2: Push.** Ask the user first, then run `git push -u origin feat/cloudflare-release`.

- [ ] **Step 3: Run the update on the Windows VM.** Work in the desktop session of the "Windows 11" Parallels VM, either the person or the VM's agent. `prlctl exec` is unavailable and setup refuses SSH.
  1. Run `npx.cmd skills add https://github.com/agentofreef/sairn-skill/tree/feat/cloudflare-release` and select sairn and sairn-init.
  2. From the Skill directory, run `node .\scripts\install-windows.cjs --update`.

  Expected on the 0.2.39 VM:
  - no Windows prompts;
  - the JSON shows `Status: "verified"`, `UpdateCheck: "installed-from-release"`, `Version: "0.2.52"`, and a Jcode version of `jcode v1.5.0 …`;
  - `sairn version --json` in a new terminal reports 0.2.52;
  - the Desktop window opens.

  `SkillRefresh` stays `unconfirmed` until the pin is on `main`, which is expected for a candidate branch.

- [ ] **Step 4: Run `--update` again.** Expected: `current-unconfirmed`, and the Daemon PID is unchanged.

- [ ] **Step 5: Enable fresh setup for Windows ARM64.** Set `"fresh": true` for `windows-arm64` and commit `release: enable Windows ARM64 fresh setup`. Merge to `main` only with the user's OK.
