# Cloudflare release distribution and Skill-pinned updates

## Why

SAIRN's pitch is lightweight. A person installs the Skills. Their agent then installs everything the Skills need: CLI, Daemon, Worker, Desktop, and Jcode if it is missing. After that, `sairn-init update` should keep the Skill and the Agent Kit in step without the person babysitting it.

The first real Windows ARM64 update (0.2.39 → 0.2.52, driven by an agent on 2026-12-10) shows how far the current path is from that:

- **Attempt one timed out on a security prompt.** The updater calls `IAttachmentExecute.Prompt` for every staged `.exe` (`confirmAttachment` in `windows-release.cjs`). That is five prompts per update: Jcode, the Desktop installer and three Runtime binaries, each with a 300 s timeout. Under default policy `CheckPolicy` returns `S_FALSE` ("Prompt") for an Internet-zone `.exe`, so the prompts always appear. The `jcode.exe` prompt was not answered in time.
- **Attempt two failed on the GitHub API.** The anonymous call to `api.github.com/.../releases/latest` returned 403. The anonymous limit is 60 requests per hour per egress IP, and the machine's egress is a shared proxy.
- **A failure throws away the downloads.** Each run deletes its random stage directory when it fails, so every retry downloads everything again, including the 118 MiB Jcode.
- **The Skill and the installed suite drift.** `npx skills add/update` delivers the Skill from `main`, while the updater installs GitHub's "Latest" release. Today `runtime-v0.2.52` is `e82b6423` and `main` is two Windows-update commits ahead of it. The updater never refreshes the Skill itself.
- **Fresh setup is off everywhere.** Both Windows pin files say `Status = 'unavailable'` and `macos-release.json` has `release.enabled: false`. Today, installing the Skills does not lead to a working install on any platform. Only the update path, which reads GitHub Latest, installs packages.

## Decided by the user

1. **Hosting.** SAIRN's own packages are hosted on the Cloudflare-hosted SAIRN site: the `foundry-router.online` zone, which is on Cloudflare in the user's account.
2. **Jcode is a dependency.** Download it only when there is none. Once Jcode exists, an update touches only the Agent Kit; "as long as there is Jcode, it's OK". SAIRN does not run Agent turns in the person's shared `jcode serve` daemon, because that would expose their logins, tools and memory to Topic and DM content. The per-turn private Jcode stays: isolated home, private socket, and credentials only in the Worker relay.
3. **Approach A: the Skill carries the release pin.** `sairn-init update` refreshes the Skill itself first, so a person never refreshes it by hand.
4. **Lightweight comes first.** After the Skills are installed, the agent's first `sairn-init` run downloads all binaries without further questions. `npx skills add` itself only copies files and cannot run code.
5. **Download sources.** Agent Kit packages download from `https://social.foundry-router.online/release/...` first, with GitHub as the fallback. Jcode downloads from its own official channel.
6. **No migration.** There are no external users yet; every build so far is a test build. Nothing needs to stay compatible with older updaters.
7. **Acceptance runs on Parallels VMs** on the maintainer Mac before a release reaches `main`.

## Depends on

**The 0.2.53 Worker change, in progress.** Published Workers up to 0.2.52 are built against Jcode's exact SHA-256 and refuse any other Jcode:
- `SAIRN_WINDOWS_JCODE_SHA256` in `native-daemon/src/bin/worker_impl/jcode/windows.rs`
- `SAIRN_MACOS_JCODE_SHA256` in `jcode.rs`

Uncommitted 0.2.53 work in this checkout (seen 2026-12-10) changes the Worker. It runs the operator-selected stock Jcode at its absolute path, with stdin on `NUL` and the prompt passed only as an opaque reference, and with no version or hash check. Download pins apply to the installer only. This design assumes the first Skill-pinned release ships that change.

## Approaches considered

- **A. Pin in the Skill (chosen).** The Skill holds the version, file names, sizes and SHA-256 of every package. A release uploads the files, then commits the pin.
  - The Skill and the binaries always match.
  - Integrity is anchored in git, so a tampered Cloudflare object cannot pass.
  - The install inputs never come from a separately maintained "latest" pointer.
  - The one cost, "clients must refresh the Skill", is removed because the update command refreshes it.
- **B. A "latest" manifest on Cloudflare** (the jcode.sh model). Releases would be upload-only. Rejected:
  - The Skill and the binaries drift again.
  - Whoever can write the bucket can swap packages.
  - A stale pointer silently serves old builds. jcode.sh shows this today: its `releases/latest/version` says `v0.95.0` while the real latest is `v1.5.0`, and its installer works only because it checks GitHub first.
- **C. B plus a signed manifest.** Stops bucket tampering, but adds key custody, rotation and the most code. That works against "lightweight".

## Design

### 1. One pin file is the only install input

Add one JSON pin file in `skills/sairn-init/scripts/`. Fresh setup and update on both OSes read only this file. For client use it replaces `macos-release.json`, `windows-arm64-release.psd1`, `windows-x64-release.psd1` and `jcode-release.json`.

It records:

- **The suite version**, as stable SemVer.
- **No Jcode fields.** Jcode keeps its own pin in `jcode-release.json`: tag, asset name, size and SHA-256 (section 5).
- **Download bases, in order:**
  1. Cloudflare: `https://social.foundry-router.online/release/<version>/`. Never use `release/latest/`, which is for people and changes during a publish.
  2. GitHub release download: `https://github.com/agentofreef/sairn-skill/releases/download/runtime-v<version>/`. This is a plain download URL, not the API.
- **Per target** (`macos-arm64`, `macos-x64`, `windows-arm64`, `windows-x64`):
  - Each asset's name, size and SHA-256.
  - For the Windows Desktop: the uninstall key and the SHA-256 of the installed app, uninstaller and `licenses/OFL-KaTeX.txt`, which `sairn-release.json` carries today.
  - Optional signer pins: the Authenticode leaf certificate SHA-256, or the Apple team ID.
  - Whether the target is open for fresh setup and update, or for update only (section 3).

### 2. Hosting (deployed 2026-12-10)

- **Where the files live.** The R2 bucket `sairn-release`, served by the Worker `sairn-release` on the route `social.foundry-router.online/release/*`. The rest of the site still goes through the Tunnel to the VPS. The Worker source and `publish.sh` live in the agent-social repo under `deploy/release-worker/`, because the public Agent Kit repo carries no SaaS deployment configuration. 0.2.52 is published there.
- **Layout.** The URL path is the object key.
  - `release/<version>/<asset>` is written once per release and never overwritten.
  - `release/latest/<asset>` is a convenience copy for people. Each publish overwrites it file by file, so updaters never use it.
- **GitHub Releases continue** as the fallback download base, through plain download URLs, never the API.
- **Jcode is never hosted by SAIRN.** It comes from its own official installer (section 5).
- **Credentials.** Wrangler 4.172.1, run through `npx`, is logged in on the maintainer Mac with the user's Cloudflare OAuth token. Keep the token out of the repo and logs.

### 3. Release process (maintainer)

1. Build on the deployment machines as today.
2. Upload every package to R2 under the new version.
3. Download each one back from its public Cloudflare URL and check its size and SHA-256.
4. Publish the GitHub Release as today.
5. Write the new pin and commit it.

Because `skills update` tracks the default branch, **whatever is on `main` reaches every client at their next update**: both the pins and the updater code. So a release goes to a candidate branch first.

- **Acceptance first.** Parallels VMs on the maintainer Mac install the Skill from the candidate branch and run native acceptance. Merging to `main` is the release.
- **Per-target state.** Each target in the pin is marked fresh setup or update only. The first pin marks all four update only. A target's fresh setup opens once it passes acceptance.
- **Hardware limits.** This Apple Silicon Mac runs ARM guests in Parallels, so Windows x64 and macOS x64 need other hardware for acceptance.
- **Driving the VMs.** `prlctl exec` needs Parallels Pro, so setup runs in the VM's own desktop session, by a person or by the VM's agent. The Windows VM accepts SSH on port 22, which is enough to read results and run unit tests. It is not enough for setup itself, which refuses SSH sessions.

`publish.sh <version> <dir>` in agent-social already does steps 2 and 3. It uploads to `release/<version>/`, verifies every public URL, and only then updates `release/latest/` and verifies again. Extend the release flow so step 5 writes the pin from the verified files and refuses to write it if any check fails. Update `docs/releasing.md` to match.

### 4. Client flow

**Fresh setup** (`install-windows.cjs --install --release-only` and `install-macos.sh` setup):
1. Read the pin.
2. Download each asset from the first base whose bytes match the pinned size and SHA-256.
3. Install CLI, Daemon, Worker and Desktop.
4. Ensure Jcode (section 5).
5. Verify as today:
   - CLI and Jcode are usable.
   - The Daemon answers over IPC v1.
   - The Worker has its capability.
   - A real Desktop window opens.
   - A Desktop-only change does not restart the Daemon.

**Update** (`--update`):

1. **Refresh the Skill.** Run a pinned version of the skills CLI (`npx skills@<x.y.z> update sairn sairn-init`; `npx.cmd` on Windows) non-interactively, with a timeout. Use the explicit scope the Skill is installed in (`-g` or `-p`) and `-y`. Derive the scope from the updater's own location. Do not trust its exit code or message: in skills 1.10.1, a failed check of a global Skill still prints "All global skills are up to date" and exits 0. The same happens when the named Skills are not in that scope.
2. **Probe freshness (my call).** Read `main`'s copy of the pin file from a non-API URL (`raw.githubusercontent.com`). Compare its version with the refreshed local pin:
   - Equal: the refresh took effect, or there was nothing new.
   - Remote newer: report "the Skill refresh did not take effect" with the manual command.
   - Probe unreachable: report "could not confirm whether a newer release exists".

   This is the only remote metadata read. Install inputs still come only from the local, refreshed Skill.
3. **Re-run the refreshed updater** from disk, with a marker so it does not refresh twice. The new code and pin take effect in the same agent session. Only changed SKILL.md text needs a new session.
4. **Compare the installed suite version with the pin.**
   - Equal: "already current". Report this only when step 2 confirmed freshness.
   - Installed newer: "installed version is ahead".
   - Installed older: install the pinned version.

   None of the no-change outcomes restarts the Daemon. If freshness could not be confirmed, the updater may still install the pinned version when the installed suite is older (my call). It never claims "already current" in that case.

The existing replacement, rollback, registry, PATH and Desktop handling in `install-windows.cjs` stays; only its inputs change. Legacy portable installs (for example `SAIRN-0.2.39\bin`) keep the receipt-less upgrade path.

### 5. Jcode as a dependency (follows the user's rule)

*Revised during planning on 2026-12-10.* An earlier draft installed Jcode with its official installer under `%LOCALAPPDATA%\jcode`. The Windows installer assumes Jcode is the suite's `bin\jcode.exe` in several places:
- the exact four-file `bin` inventory;
- `PATH` resolving `jcode` there;
- receipts that record its hash;
- Agents created with that path.

Moving Jcode would change all of these, plus the Worker's executable ACL handling, launcher handling and Jcode's own self-updates. Keeping Jcode where it is needs none of that and still downloads it only once.

- **Jcode stays where the suite keeps it.** On Windows that is `<SAIRN bin>\jcode.exe`; on macOS it is the Runtime's `jcode`. Agents, `PATH` checks and receipts already point there.
- **Download it only when the install has no official Jcode.** Fresh installs and legacy portable upgrades download the pinned official build once. The source is Jcode's own GitHub release download URL, never the API. The download is checked against the size and SHA-256 in `jcode-release.json`:
  - tag `v1.5.0`;
  - `jcode-windows-aarch64.exe`: 124368384 bytes;
  - `jcode-windows-x86_64.exe`: 160230912 bytes.
- **Updates keep the installed official Jcode.** This applies when the previous verified install records an official Jcode (its `jcodeTag` is set). The update copies that exact file into the new suite after checking it against the receipt's SHA-256. It never downloads or replaces it.
- **The one exception is the old build.** A previous install that only has the old SAIRN-built `v1.4.0-sairn.1` gets the official Jcode once.
- **No version gate** beyond the download-time check (my call, consistent with the user's rule and the 0.2.53 Worker). A turn that fails because of Jcode is reported as such.
- **Remove from client code** the re-download of Jcode on every update, its GitHub API metadata lookup and its attachment prompt.
- **The 0.2.39 ARM64 machine** has Agents pointing at the portable `SAIRN-0.2.39\bin\jcode.exe`.
  - The new standard install downloads official Jcode once.
  - Existing Agents keep their path.
  - Native acceptance must check whether the Worker can drive that old patched build. If it cannot, those Agents need re-creating.

### 6. Download marking and OS approvals (my call; reverses a documented promise)

- **Windows:** stop writing `Zone.Identifier` on SAIRN's files. Remove the `IAttachmentExecute` prompt flow and its zone enforcement. Starting the Desktop installer and the Daemon then raises no attachment prompt.
- **macOS:** stop adding `com.apple.quarantine` to SAIRN's files. Keep the `codesign` verification and the optional team pins.
- **What still protects people:** integrity from the git-pinned SHA-256, optional signer pins, Defender/Gatekeeper real-time protection and device policy.
- **What setup must still never do:** disable or weaken Defender, SmartScreen or Gatekeeper; add exclusions; strip the marks from files the person downloaded themselves; or run elevated.
- **Docs:** README, SKILL.md and the setup references promise to "preserve download marking and respect OS approval prompts". Update them.

### 7. Deletions (lightweight)

Remove the code a client can reach for:

- **GitHub API discovery and asset metadata.**
  - `windows-release.cjs`: `latestRelease`, `publishedRelease`, `publishedAsset`, `advertisedAsset`, `readReleaseManifest`.
  - `install-macos.sh`: `latest_release`, `check_public_release`, `check_release_asset`.
- **Jcode staging.**
- **The attachment prompt:** `confirmAttachment`, `markZone`, `requireZone` and `windows-attachment.ps1`.
- **The separate fresh-setup pin files.**
- **Building from source on the person's machine.**
  - Windows: the source fallback in `windows-build.cjs` and `windows-source.ps1`.
  - macOS: checkout, build and the source cache.

  Maintainers keep their build scripts under `scripts/`.

The first implementation plan covers the Node client on Windows. The maintainer PowerShell staging path stays as it is for now: `install-windows.ps1`, `windows-source.ps1`, `windows-attachment.ps1` and `windows-*-release.psd1`. `sairn-release.json` remains the maintainer's input for the Windows Desktop receipt hashes. Updaters stop reading it. The builder makes the exact file-level cuts, as long as each removed behavior is gone and the remaining flow is tested.

### 8. Migration

None (user, 2026-12-10). There are no external users, so old updaters and their metadata formats are not supported. Test machines refresh their Skill once by hand. The 0.2.39 Windows ARM64 VM is the main acceptance case: after one Skill refresh, an update downloads about 9 MiB from Cloudflare, installs official Jcode once, and shows no prompts.

## Goals

- Fresh setup and update make no GitHub API call and need no human click.
- The Skill and the installed suite are always the same release.
- A typical update downloads only SAIRN's packages, about 9–11 MiB per platform.

## Non-goals

- Changing the SaaS, the Tunnel, Daemon IPC, Agent isolation or the per-turn Jcode model.
- Hosting or mirroring Jcode, or checking Jcode's version per turn.
- Signing the manifest.
- A download cache: the packages are small and a retry re-downloads them.
- Background or automatic update checks: updates stay explicit.

## Anti-goals

- Reporting "already current" when freshness could not be confirmed.
- A `latest` pointer that can silently go stale.
- Any step that needs a person at the desktop clicking prompts.
- Running Agent turns in the person's own Jcode daemon.

## Tests and acceptance

- **Unit tests:**
  - parsing and validating the pin;
  - falling back to the next base on an unreachable host and on a hash or size mismatch;
  - the version outcomes;
  - refresh success, silent failure (the freshness probe catches it), timeout, and a re-run without a second refresh;
  - Jcode present (bundled, official or legacy) versus missing, with the bundled file carried over byte-for-byte;
  - Windows staging without prompts.

  Update `scripts/test-windows-*.cjs` and `skills/sairn-init/scripts/test-install-macos.py`, which currently stub the GitHub API and the attachment prompts.
- **Native acceptance** on Windows ARM64, Windows x64, macOS arm64 and macOS x64:
  - fresh setup from a newly added Skill;
  - update from the previous suite, where existing Agents still answer;
  - update with the Skill refresh failing;
  - update with Cloudflare unreachable, falling back to GitHub;
  - Jcode missing or present;
  - the 0.2.39 legacy ARM64 upgrade, including its existing Agents;
  - a repeat run that does not restart the Daemon.
- **Release version:** bump it per `release-versions.json` when shipping.

## Left to the builder

- The pin file's name and exact schema.
- The script structure.
- How the Skill's install scope is detected.
- The R2 upload tool: wrangler or the S3 API.
- Cache headers.
- The skills CLI version to pin.
- Which Jcode binary path to record, within the section 5 rules.
- The exact deletions and how the tests are reshaped.
