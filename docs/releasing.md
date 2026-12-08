# Build and publish Agent Kit

Release from the deployment machines, not GitHub Actions. One version in `release-versions.json` covers CLI, Daemon, Worker, and Desktop. Platform and architecture are build targets, not version lines. Bump that version, run `node scripts/sync-release-versions.mjs --write`, and keep the lockfiles in sync. The patched Jcode version is pinned separately; build the Worker against the hash of the final Jcode executable.

## Build

**macOS 14+:** Run on a Mac with Xcode Command Line Tools, Rustup and Node.js. The deployment builder takes a new absolute output directory and `arm64` or `x64`:

```sh
bash scripts/build-macos.sh /absolute/new-output arm64
bash scripts/build-macos.sh /absolute/new-intel-output x64
```

Without a Developer ID, the outputs are for local verification only. For distribution, set `SAIRN_APPLE_SIGNING_IDENTITY` to the Developer ID Application identity and `SAIRN_APPLE_NOTARY_PROFILE` to the existing notarytool Keychain profile. The builder signs Jcode before building the Worker, signs the suite, notarizes it, staples Desktop, and writes the Runtime archive and Desktop ZIP with SHA-256 checksums to `packages/`. Pin the final signed `runtime/jcode` hash separately.

**Windows 11:** Run native PowerShell 5.1 on the deployment machine. Use `scripts\build-windows.ps1 -Platform arm64` or `-Platform x64`. The local output is a private test package, not a release. A cross-build on ARM64 does not replace validation on native x64.

For the signed Windows release, sign and timestamp the patched native `jcode.exe` first. Export its lowercase SHA-256 as `SAIRN_WINDOWS_JCODE_SHA256` and rebuild the two Runtime binaries with `cargo build --locked --release --target <msvc-target> --manifest-path native-daemon/Cargo.toml --features native-worker --bin agent-social-runtime --bin agent-social-worker`. Rebuild `sairn` with the matching CLI manifest and target. Sign and timestamp those three executables with the approved release identity. The Runtime ZIP contains only those three executables at its root; publish the signed Jcode separately.

Build the Desktop NSIS bundle separately with the matching Rust target and `npm run tauri -- build --ci --target <msvc-target> --bundles nsis` in `desktop-tauri`. Supply the approved timestamped signing command through the deployment-only Tauri override `bundle.windows.signCommand` (with `%1` for the executable). Keep `currentUser` install mode. Setup uses the validated fresh-install `/S` route, not an NSIS passive `/P` upgrade. Verify Authenticode and public trust on the installer, installed app, and installed uninstaller. The release pins use SHA-256 of the leaf certificate DER, **not** its SHA-1 thumbprint. The NSIS stub need not be the same machine type as the installed app.

## Acceptance

- On each native target, install both Skills from a clean workspace using the public `npx skills add agentofreef/sairn-skill` entry. Use a disposable GUI user and normal OS policy. Run full setup twice, verifying CLI and Jcode on the new shell's `PATH`, the expected versions, Worker capability, Daemon IPC v1 and a visible Desktop window. Confirm the second run and Desktop-only changes do not restart or stop the Daemon.
- On Windows, use `npx.cmd skills add agentofreef/sairn-skill` and run `node .\scripts\install-windows.cjs --install` from the installed Skill under the effective default client PowerShell policy. A maintainer build or setup under a different script policy does not validate the clean-machine entry. Check separately that a silent Desktop installer refuses a second install into the same directory and leaves the running app and Daemon unchanged.
- Run the approved-release path on the exact signed bytes. Check the rejection-to-source path separately, including a machine missing build prerequisites. Record actual outcomes and approval prompts; a build, test harness, or emulated install is not native release acceptance.
- On Windows, run `node scripts/test-windows-runtime.cjs <bin-dir> <jcode-exe> <version> <jcode-sha256> <arm64-or-x64>` as a standard user on an isolated host without another Daemon. Use the files installed by `sairn-init`, or copy the candidate executables into a protected, owner-only NTFS directory so they inherit its ACL. The Daemon refuses to launch a Worker from an ordinary extracted folder. This test checks private IPC, Worker supervision, Git enrollment, and synthetic Topic and DM replies; it does not sign in to production.
- Run `npm test` and `npm run build` in `desktop-tauri`, the Rust tests for each crate, and `node --test scripts/test-windows-install.cjs scripts/test-windows-build.cjs scripts/test-windows-release.cjs`. Match the packaged architecture and version against the release. Exercise Desktop with a stopped Daemon separately; installing or launching it must not start the Daemon.
- Review the precise source and bundle inventory. Include required dependency notices (including Jcode and KaTeX), a dependency inventory/SBOM for shipped binaries and web assets, and SHA-256 checksums. Keep test accounts, logs, private paths, signing configuration, and secrets out of repository and release assets.

## Publish and pin

1. Publish the reviewed standalone source and create `source-v<version>` at that exact commit. In a follow-up commit update the source pin shared by the macOS and Windows setup entries in `skills/sairn-init/scripts/macos-release.json`, and the PowerShell maintainer pin in `Get-WindowsSourcePlan` in `skills/sairn-init/scripts/windows-source.ps1`. Never resolve an unpinned branch at install time.
2. Publish the accepted signed packages in a stable GitHub Release at `runtime-v<version>`. Leave unsigned or partial candidates out of that release. The service must report the uploaded SHA-256 digests for the files before enabling a release pin.
3. Update the platform release contracts in the Skill. For macOS set `tag`, `version`, `team_id`, and each enabled target's `runtime` and `desktop` fields (`name`, tagged `url`, `sha256`) plus `jcode_sha256`. For Windows set `Status = 'ready'`, `Version`, and the exact asset names, digests and signer pins. Pin `Jcode.VersionOutput` from the executable's `--no-update --no-selfdev --version`; pin the installed Desktop and uninstaller digests, signers and `UninstallKey`. The installer validates all fields before installing.
4. Recheck the anonymous public entry and the enabled install routes, then update any old installation links. Agent Kit must build without access to the SaaS, Mobile, or legacy Skill repositories.
