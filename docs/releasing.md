# Build and publish Agent Kit

Build, upload, and publish every release manually from the deployment machines. Do not use GitHub Actions to build, upload, or publish releases. One version in `release-versions.json` covers CLI, Daemon, Worker, and Desktop. Platform and architecture are build targets, not version lines. Bump that version, run `node scripts/sync-release-versions.mjs --write`, and keep the lockfiles in sync.

On Windows, fresh setup and `sairn-init update` both install only the version in `skills/sairn-init/scripts/release-pin.json` (see [Release pin](#release-pin-windows)). On macOS, fresh Skill setup uses the pinned SAIRN release, and explicit `sairn-init update` checks GitHub's latest stable Agent Kit release anonymously, then verifies the selected tag and native package digests without a per-version Skill refresh. Both routes obtain Jcode separately from the official `1jehuang/jcode` release pinned in `skills/sairn-init/scripts/jcode-release.json`, including when SAIRN is built from source. Each target pins the download and extracted executable digests. Do not build, re-sign, or redistribute Jcode. On macOS, preserve its original signature and quarantine. Developer ID signatures on SAIRN's macOS packages are optional; enforce a configured team ID. Windows setup checks each package's size and SHA-256, not its Authenticode signature. Record required OS approvals without disabling Gatekeeper, SmartScreen, or device policy.

## Build

**macOS 14+:** Run on a Mac with Xcode Command Line Tools, Rustup and Node.js. The deployment builder takes a new absolute output directory and `arm64` or `x64`:

```sh
bash scripts/build-macos.sh /absolute/new-output arm64
bash scripts/build-macos.sh /absolute/new-intel-output x64
```

The builder writes the Runtime archive and Desktop ZIP with SHA-256 checksums to `packages/`, using ad hoc code signatures by default. It builds the Worker against the matching official Jcode executable hash in the manifest. Optionally pass an absolute path to the official extracted executable as the third argument to verify its architecture, hash, signature and quarantine without launching it. For Developer ID distribution, set `SAIRN_APPLE_SIGNING_IDENTITY` to the Developer ID Application identity and `SAIRN_APPLE_NOTARY_PROFILE` to the existing notarytool Keychain profile. Only SAIRN's binaries and Desktop go into the submission; the builder staples Desktop after notarization succeeds. Set `SAIRN_APPLE_NOTARY_PREPARE=1` to stage a private `notarization.zip` without submitting. Preparation does not produce publishable packages.

**Windows 11:** Run native PowerShell 5.1 on the deployment machine. To stage a version before its source tag is published, run `scripts\build-windows.ps1 -Platform arm64 -SourceRoot $PWD` (or `-Platform x64`) from the reviewed standalone checkout. It must contain the matching official Jcode manifest. A cross-build on ARM64 does not replace validation on native x64.

Use the Node entry for client installs and upgrades. The maintainer PowerShell path is for staging and testing, not for establishing an upgrade baseline. Without a SAIRN receipt, `--update` is the same as `--install`. A Runtime in the standard location without a receipt is reused only if its files match the downloaded release.

The Windows builder downloads and validates the matching upstream `jcode.exe` and builds the Worker against its exact SHA-256. For a manual Runtime build, set `SAIRN_WINDOWS_JCODE_SHA256` to that official executable hash and build with `cargo build --locked --release --target <msvc-target> --manifest-path native-daemon/Cargo.toml --features native-worker --bin agent-social-runtime --bin agent-social-worker`. Build `sairn` with the matching CLI manifest and target. If signing, sign and timestamp those three SAIRN executables before packaging. Only those executables go in the Runtime ZIP. Do not upload Jcode to the SAIRN release.

Build the Desktop NSIS bundle separately with the matching Rust target and `npm run tauri -- build --ci --target <msvc-target> --bundles nsis` in `desktop-tauri`. Keep `currentUser` install mode. Setup uses the fresh-install `/S` route, not an NSIS passive `/P` upgrade. The NSIS stub need not match the installed app's architecture. If signing, supply the timestamped signing command through the deployment-only Tauri override `bundle.windows.signCommand` (with `%1` for the executable), and verify the issuer for the installer, installed app, and uninstaller.

## Acceptance

- On each native target, install both Skills from a clean workspace using the public `npx skills add agentofreef/sairn-skill` entry. Use a disposable GUI user and normal OS policy. Run full setup twice, verifying CLI and Jcode on the new shell's `PATH`, the expected versions, Worker capability, Daemon IPC v1 and a visible Desktop window. Confirm the second run and Desktop-only changes do not restart or stop the Daemon.
- On Windows, use `npx.cmd skills add agentofreef/sairn-skill` and run `node .\scripts\install-windows.cjs --install --release-only` from the installed Skill under the effective default client PowerShell policy. A maintainer build or setup under a different script policy does not validate the clean-machine entry. Check separately that a silent Desktop installer refuses a second install into the same directory and leaves the running app and Daemon unchanged.
- Run the release-only path on the exact bytes to publish. Check that a missing or rejected release stops before a source build. Exercise the maintainer source route separately. On macOS, validate the official Jcode executable with its original download marking; an OS block is not fixed by notarizing SAIRN. Record actual outcomes and approval prompts; a build, test harness, or emulated install is not native release acceptance.
- On each native target, install the previous suite and run `sairn-init update` with an already-installed on-demand Skill. Verify successful replacement, the before/after versions and exact release notes, IPC v1, and a new Desktop window. Check that a repeat, an ahead-of-release install, and no published stable release do not replace anything or restart the Daemon. Rate limits and bad API data must report an unconfirmed check. Without approved fallback, missing or corrupt native packages must report an unavailable update, not “already up to date.” Exercise same-version approved fallback separately and confirm that sessions, model settings, worktrees, and startup policy survive, including after a failed replacement.
- On Windows, run `node scripts/test-windows-runtime.cjs <bin-dir> <jcode-exe> <version> <jcode-sha256> <arm64-or-x64>` as a standard user on an isolated host without another Daemon. Use the files installed by `sairn-init`, or copy the candidate executables into a protected, owner-only NTFS directory so they inherit its ACL. The Daemon refuses to launch a Worker from an ordinary extracted folder. This test checks private IPC, Worker supervision, Git enrollment, and synthetic Topic and DM replies; it does not sign in to production.
- In `desktop-tauri`, install the locked dependencies with `npm ci`, then run `npm test` and `npm run build`. Run the Rust tests for each crate and `node --test scripts/test-release-pin.cjs scripts/test-write-release-pin.mjs scripts/test-skill-refresh.cjs scripts/test-windows-install.cjs scripts/test-windows-build.cjs scripts/test-windows-release.cjs scripts/test-windows-update.cjs`. Match the packaged architecture and version against the release. Exercise Desktop with a stopped Daemon separately; installing or launching it must not start the Daemon.
- Review the precise source and bundle inventory. Include required dependency notices (including Jcode and KaTeX), a dependency inventory/SBOM for shipped binaries and web assets, and SHA-256 checksums. Keep test accounts, logs, private paths, signing configuration, and secrets out of repository and release assets.

## Publish and pin

1. Publish reviewed standalone source and tag its exact commit `source-v<version>`. Enable updater source fallback only for that exact approved tag and commit SHA at the selected release's version, with the same official Jcode pin as the Skill. Maintain the shared source pin in `skills/sairn-init/scripts/macos-release.json` and the maintainer pin in `Get-WindowsSourcePlan` in `skills/sairn-init/scripts/windows-source.ps1`. If the macOS builder changes, update `SOURCE_BUILDER_SHA256` in `skills/sairn-init/scripts/install-macos.sh` to match the reviewed builder. Never resolve a floating branch.
2. Manually publish a public GitHub Release at `runtime-v<major>.<minor>.<patch>` with the complete [assets](#release-assets). Write short notes as the user-facing update message that `sairn-init update` will summarize: describe what changed for users, not how components are packaged or operated by maintainers. Do not mark the release as a draft or prerelease. Keep Jcode off the SAIRN release. Verify the intended Agent Kit release and its public assets before marking it **Latest**; then confirm the anonymous releases/latest endpoint returns that tag, not a different release. Do not publish SaaS or Mobile here.
3. Maintain separate pins for fresh setup; these are not the update target. When enabling fresh setup, pin the exact tag, version, asset names, tagged URLs, and SHA-256 digests in `skills/sairn-init/scripts/macos-release.json` and, for the maintainer PowerShell path, the Windows platform release files (`windows-<arch>-release.psd1`). Keep `jcode_sha256` and, for Developer ID builds, `team_id` in the macOS pin. Set those Windows pins to `Status = 'ready'` only with verified Desktop and Jcode metadata and any applicable signer pins. Recheck the public Skill entry and the enabled routes. Agent Kit must build without the SaaS, Mobile, or retired Skill repositories.

## Release pin (Windows)

Windows setup and updates install only the version in `skills/sairn-init/scripts/release-pin.json`. Publish in this order:

1. Build the packages as above.
2. Upload them to the SAIRN release site with `deploy/release-worker/publish.sh <version> <dir>` from the agent-social repository. It writes `release/<version>/` first, checks every public URL, and only then updates `release/latest/`, which is for people; updaters never use it.
3. Publish the GitHub Release as above. It is the fallback download location.
4. On a candidate branch, run `node scripts/write-release-pin.mjs <version> <dir>`. It refuses to write the pin unless both locations serve every package byte for byte.
5. Accept natively: on each Parallels VM, install the Skills from the branch with `npx.cmd skills add https://github.com/agentofreef/sairn-skill/tree/<branch>`, then run setup and `--update`. Apple Silicon hosts run ARM guests, so x64 targets need other hardware.
6. After acceptance, merge to `main`. Merging is the release: `sairn-init update` refreshes the Skills from `main`, so anything merged there reaches every Windows client at its next update.

## Jcode copy

Windows setup downloads the pinned official Jcode (`skills/sairn-init/scripts/jcode-release.json`) from `https://social.foundry-router.online/release/jcode/<tag>/` first and from Jcode's GitHub release second. Change the Jcode pin rarely. Workers up to 0.2.52 accept only the Jcode hash they were built with, so change it together with a suite built against the new Jcode. To change it:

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
