# Build and publish Agent Kit

Build, upload, and publish every release manually from the deployment machines. Do not use GitHub Actions to build, upload, or publish releases. One version in `release-versions.json` covers CLI, Daemon, Worker, and Desktop. Platform and architecture are build targets, not version lines. Bump that version, run `node scripts/sync-release-versions.mjs --write`, and keep the lockfiles in sync.

On Windows and macOS, fresh setup and `sairn update` (the `sairn-init update` Skill request for pre-0.2.67 clients) install only the version in `skills/sairn-init/scripts/release-pin.json` (see [Release pin](#release-pin)). Both use a Jcode that is already installed and runs, whatever its build; only when there is none do they install the official `1jehuang/jcode` release pinned in `skills/sairn-init/scripts/jcode-release.json`, from the SAIRN release site's copy and then from Jcode's GitHub release (see [Jcode copy](#jcode-copy)). Each target pins the download and extracted executable digests. Do not build, re-sign, or repackage Jcode. Setup adds no download marking. Developer ID signatures on SAIRN's macOS packages are optional; enforce a configured team ID (`macosTeamId` in the pin). Windows setup checks each package's size and SHA-256, not its Authenticode signature. Record required OS approvals without disabling Gatekeeper, SmartScreen, or device policy.

## Build

Before building, check `skills/sairn-init/scripts/skill-history.json` with `node scripts/skill-history.cjs` in a full checkout. For a previous official Skill tree not yet listed, run `node scripts/skill-history.cjs <full-reviewed-commit-sha>` and review the printed entry before adding it. Use the exact commit users installed **after** the pin was written, including any later changes to the Skills. A `source-v` build tag can still contain the previous pin. Never take hashes from a user's installation. This check uses local Git and tar only; the Windows updater does not need them to read history.

Run `node scripts/skill-history.cjs "$(git rev-parse HEAD)"` on the candidate as well. It checks that the Windows updater can reproduce each Git tree ID from the installed files without Git. Keep tracked Skill files non-executable (`100644`) and text stored with LF. The updater checks a global Git lock against both the tree ID and the recorded commit's content; SHA-256 locks are compared directly.

For Artifact v1, keep `desktop-tauri/artifact-renderer` identical to the SaaS Web source snapshot under `web/vendor/artifact-renderer`. Both builds resolve the private package locally. Include `@openuidev/react-lang` 1.3.0, `@openuidev/lang-core` 1.3.0 and `zod` 4.3.6 (MIT) in the production dependency inventory. Generate the desktop web SBOM with `npm --prefix desktop-tauri sbom --package-lock-only --omit=dev --sbom-format=cyclonedx`. Verify the version-matched Daemon and CLI together; an older proxy cannot forward grant-generation guards.

**macOS 14+:** Run on a Mac with Xcode Command Line Tools, Rustup and Node.js. The deployment builder takes a new absolute output directory and `arm64` or `x64`:

```sh
bash scripts/build-macos.sh /absolute/new-output arm64
bash scripts/build-macos.sh /absolute/new-intel-output x64
```

The builder writes the Runtime archive and Desktop ZIP with SHA-256 checksums to `packages/`, using ad hoc code signatures by default. The Worker runs any Jcode build, so the official Jcode only fills the Runtime manifest's informational Jcode fields. Optionally pass an absolute path to the official extracted executable (from the SAIRN release site's copy or Jcode's release) as the third argument to verify its architecture, hash and signature without launching it. For Developer ID distribution, set `SAIRN_APPLE_SIGNING_IDENTITY` to the Developer ID Application identity and `SAIRN_APPLE_NOTARY_PROFILE` to the existing notarytool Keychain profile. Only SAIRN's binaries and Desktop go into the submission; the builder staples Desktop after notarization succeeds. Set `SAIRN_APPLE_NOTARY_PREPARE=1` to stage a private `notarization.zip` without submitting. Preparation does not produce publishable packages.

**Windows 11:** Run native PowerShell 5.1 on the deployment machine. To stage a version before its source tag is published, run `scripts\build-windows.ps1 -Platform arm64 -SourceRoot $PWD` (or `-Platform x64`) from the reviewed standalone checkout. It must contain the matching official Jcode manifest. A cross-build on ARM64 does not replace validation on native x64.

Use the Node entry for client installs and upgrades. The maintainer PowerShell path is for staging and testing, not for establishing an upgrade baseline. Without a SAIRN receipt, `--update` is the same as `--install`. A Runtime in the standard location without a receipt is reused only if its files match the downloaded release.

The Worker runs whatever Jcode build is installed, so a Runtime build needs no Jcode hash (the `SAIRN_*_JCODE_SHA256` variables the builders still set are ignored). For a manual Runtime build, build with `cargo build --locked --release --target <msvc-target> --manifest-path native-daemon/Cargo.toml --features native-worker --bin agent-social-runtime --bin agent-social-worker`. Build `sairn` with the matching CLI manifest and target. If signing, sign and timestamp those three SAIRN executables before packaging. Only those executables go in the Runtime ZIP. Do not upload Jcode to the SAIRN release.

Build the Desktop NSIS bundle separately with the matching Rust target and `npm run tauri -- build --ci --target <msvc-target> --bundles nsis` in `desktop-tauri`. Keep `currentUser` install mode. Setup uses the fresh-install `/S` route, not an NSIS passive `/P` upgrade. The NSIS stub need not match the installed app's architecture. If signing, supply the timestamped signing command through the deployment-only Tauri override `bundle.windows.signCommand` (with `%1` for the executable), and verify the issuer for the installer, installed app, and uninstaller.

## Acceptance

- On each native target, install all three Skills from a clean workspace using the public `npx skills add agentofreef/sairn-skill` entry. Use a disposable GUI user and normal OS policy. Run full setup twice, verifying CLI and Jcode on the new shell's `PATH`, the expected versions, Worker capability, Daemon IPC v1 and a visible Desktop window. Confirm the second run and Desktop-only changes do not restart or stop the Daemon.
- On Windows, use `npx.cmd skills add agentofreef/sairn-skill` and run `node .\scripts\install-windows.cjs --install --release-only` from the installed Skill under the effective default client PowerShell policy. A maintainer build or setup under a different script policy does not validate the clean-machine entry. Check separately that a silent Desktop installer refuses a second install into the same directory and leaves the running app and Daemon unchanged.
- Run the release-only path on the exact bytes to publish. Check that a missing or rejected release stops without changing the installation. Record actual outcomes and approval prompts; a build, test harness, or emulated install is not native release acceptance.
- On each native target, run `sairn update --check --json` outside the install project and verify it changes no installation files or services. Test the `sairn-init update` bridge separately with a pre-0.2.67 CLI and the two original Skills. A bridge upgrade followed by a CLI no-op does **not** test self-replacement.
- On Windows, test independent `.agents/skills` and `.claude/skills` copies in isolation. Keep the lock current and put a known older official copy on one side, then reverse the sides. Exercise both entry points with the candidate refresh logic. Check the actual files, original scope and branch, and absence of unrequested Skills. Repeat with a local edit on each side: preflight must identify the affected Skill and leave both copies and the lock untouched. Test project and global locks separately. A simulated PowerShell timeout during replacement must retain the recovery lock and backup and identify the failed step.
- In an isolated native GUI session, start from a verified **older** suite that already supports `sairn update`. For the first such release, use a lower-version test build and isolated test pins, without changing the public pin or relaxing package checks. Run the installed `sairn update --json` across versions. Require `updated`, matched before/after versions, `sairn --version --json` on PATH in a new shell, IPC v1 and a new Desktop window. On Windows check that the running CLI image is replaced, the retired image disappears after exit, and an additional CLI blocks replacement. Verify rollback and preservation of sessions, model settings, worktrees and startup policy after a failed replacement.
- In an isolated Windows test account, interrupt before the file switch and again after verified activation but before cleanup. On a new explicit update verify `recovery: verified-existing`, the final version, preserved backup and unchanged user data. Confirm that the completed replacement does not restart. Test an active installer, a mixed suite and a replacement without IPC separately: none may reclaim the lock. Check text progress during a long wait and a single JSON response in `--json` mode.
- A repeat and an ahead-of-pin install must not replace anything or restart the Daemon. An unreachable freshness probe with a matching pin must report `current-unconfirmed` in the helper and `update_unconfirmed` in the CLI. Missing or corrupt native packages are not “already up to date.”
- On Windows, run `node scripts/test-windows-runtime.cjs <bin-dir> <jcode-exe> <version> <jcode-sha256> <arm64-or-x64> <mode>` once each with `project`, `folder` and `standalone`, as a standard user on an isolated host without another Daemon. Use the files installed by `sairn-init`, or copy the candidate executables into a protected, owner-only NTFS directory so they inherit its ACL. The Daemon refuses to launch a Worker from an ordinary extracted folder. This test checks private IPC, Worker supervision, Git enrollment, a non-Git snapshot with real file reads, and synthetic Topic and DM replies; it does not sign in to production.
- In `desktop-tauri`, install the locked dependencies with `npm ci`, then run `npm test` and `npm run build`. Run the Rust tests for each crate and `python3 skills/sairn-init/scripts/test-install-macos.py` and `node --test scripts/test-release-pin.cjs scripts/test-write-release-pin.mjs scripts/test-skill-refresh.cjs scripts/test-windows-install.cjs scripts/test-windows-build.cjs scripts/test-windows-release.cjs scripts/test-windows-update.cjs`. Match the packaged architecture and version against the release. Exercise Desktop with a stopped Daemon separately; installing or launching it must not start the Daemon.
- Review the precise source and bundle inventory. Include required dependency notices (including Jcode and KaTeX), a dependency inventory/SBOM for shipped binaries and web assets, and SHA-256 checksums. Keep test accounts, logs, private paths, signing configuration, and secrets out of repository and release assets.

## Publish and pin

1. Publish reviewed standalone source and tag its exact commit `source-v<version>`. Maintain the maintainer pin in `Get-WindowsSourcePlan` in `skills/sairn-init/scripts/windows-source.ps1`. Never resolve a floating branch.
2. Manually publish a public GitHub Release at `runtime-v<major>.<minor>.<patch>` with the complete [assets](#release-assets). Write short notes as the user-facing update message that `sairn-init update` will summarize: describe what changed for users, not how components are packaged or operated by maintainers. Do not mark the release as a draft or prerelease. Keep Jcode off the SAIRN release. Verify the intended Agent Kit release and its public assets, then mark it **Latest** for people browsing GitHub; clients never read Latest. Do not publish SaaS or Mobile here.
3. Clients read only `release-pin.json` (below). For the maintainer PowerShell path, keep the Windows platform release files (`windows-<arch>-release.psd1`) and set them to `Status = 'ready'` only with verified Desktop and Jcode metadata and any applicable signer pins. Recheck the public Skill entry. Agent Kit must build without the SaaS, Mobile, or retired Skill repositories.

## Release pin

Setup and updates on Windows and macOS install only the version in `skills/sairn-init/scripts/release-pin.json`. Publish in this order:

1. Build the packages as above.
2. Upload them to the SAIRN release site with `deploy/release-worker/publish.sh <version> <dir>` from the agent-social repository. It writes `release/<version>/` first, checks every public URL, and only then updates `release/latest/`, which is for people; updaters never use it.
3. Publish the GitHub Release as above. It is the fallback download location.
4. On a candidate branch, run `node scripts/write-release-pin.mjs <version> <dir>`. It refuses to write the pin unless both locations serve every package byte for byte.
5. Accept natively: on each Parallels VM, install the Skills from the branch with `npx skills add https://github.com/agentofreef/sairn-skill/tree/<branch>` (`npx.cmd` on Windows), then run setup and `--update`. Apple Silicon hosts run ARM guests, so x64 targets need other hardware.
6. After acceptance, merge to `main`. Clients tracking the default branch receive that pin on their next update. Explicit branch and tag selections stay in effect.
7. Return any disposable acceptance installation meant to track `main` to the default source in its original scope. On Windows follow [Return to the default branch](../skills/sairn-init/references/setup-windows.md#return-to-the-default-branch). Verify the actual files and lock entries after another refresh. Keep a separate older default installation for a real cross-version upgrade from outside the project. Record the before and after versions, confirmed refresh, IPC and running Desktop. A clean install or `--check` alone cannot establish that upgrade.

## Jcode copy

Setup on both platforms downloads the pinned official Jcode (`skills/sairn-init/scripts/jcode-release.json`) from `https://social.foundry-router.online/release/jcode/<tag>/` first and from Jcode's GitHub release second. Setup uses any installed Jcode that runs, so the pin only decides what is installed when there is none. Change it rarely; since 0.2.57 Workers run any Jcode build, so the pin can change without rebuilding the suite. To change it:

1. Download the four assets (`jcode-windows-aarch64.exe`, `jcode-windows-x86_64.exe`, `jcode-macos-aarch64.tar.gz`, `jcode-macos-x86_64.tar.gz`) and `LICENSE` from the new Jcode release, and check each against the new pin.
2. Upload each to `sairn-release/release/jcode/<tag>/<name>` with `npx wrangler@4.172.1 r2 object put <bucket path> --file <file> --remote`, then check the SHA-256 of every public URL.
3. Update `jcode-release.json` on a candidate branch and accept it natively as above.

Never replace a file under an existing `release/jcode/<tag>/`.

## Release assets

Upload all four filenames below for each `{arch}` (`arm64` and `x64`):

- `sairn-runtime-macos-{arch}.tar.gz`
- `sairn-desktop-macos-{arch}.zip`
- `sairn-runtime-windows-{arch}.zip`
- `sairn-desktop-windows-{arch}.exe`

Each expected asset must appear once, with state `uploaded`, its exact `https://github.com/agentofreef/sairn-skill/releases/download/<tag>/<name>` URL, and GitHub's `sha256:` digest matching the published bytes. The same checks apply to `sairn-release.json`. A checksum in the release notes is not a substitute for the asset digest.

Include `sairn-release.json` (at most 64 KiB). Windows requires it and the appropriate architecture entry. macOS does not require the manifest; if supplied, `macos_team_id` may be omitted, `null`, or the Developer ID team ID. `version` is the suite SemVer without `runtime-v`. Include both `windows.arm64` and `windows.x64` with the following fields, illustrated for one target:

```json
{
  "version": "<suite-version>",
  "macos_team_id": null,
  "windows": {
    "arm64": {
      "Desktop": {
        "UninstallKey": "SAIRN",
        "AppSha256": "<app-sha256>",
        "UninstallerSha256": "<uninstaller-sha256>",
        "NoticeSha256": "<notice-sha256>"
      },
      "Jcode": {
        "Sha256": "<official-jcode-executable-sha256>",
        "VersionOutput": "<exact-official-jcode-version-output>"
      }
    }
  }
}
```

Independently extract and review each final NSIS payload without running the installer. Hash the packaged app, uninstaller, and `licenses/OFL-KaTeX.txt`, and verify the uninstall key. Use 64-digit hex hashes without a `sha256:` prefix in the manifest. Jcode's executable hash must match the Skill's official pin for that architecture; record the verified upstream executable's exact `--no-update --no-selfdev --version` output. The manifest supplies data only, never installer commands or source URLs.
