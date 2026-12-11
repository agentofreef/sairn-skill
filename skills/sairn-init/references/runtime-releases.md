# SAIRN suite releases

| Platform | Release pin |
| --- | --- |
| [Windows 11 ARM64 and x64](setup-windows.md) | [`release-pin.json`](../scripts/release-pin.json) |
| [macOS 14+ Apple Silicon and Intel](setup-macos.md) | [macOS setup status](../scripts/macos-release.json) |

## Windows

The Skill's `release-pin.json` is the only install input for fresh setup and updates. It names the suite version and each package's name, size, and SHA-256.

- **Downloads.** Packages download from `https://social.foundry-router.online/release/<version>/`. If that fails, they download from `https://github.com/agentofreef/sairn-skill/releases/download/runtime-v<version>/`. Neither location involves the GitHub API.
- **Updates.** `sairn-init update` refreshes the Skills first, so the pin it reads is the newest one published on `main`. It then checks that against the pin on `main`.
- **Jcode.** Jcode is the pinned official release in [`jcode-release.json`](../scripts/jcode-release.json). It downloads from the SAIRN release site's copy at `https://social.foundry-router.online/release/jcode/<tag>/`, then from Jcode's own GitHub release, and both are checked against the pinned size and SHA-256. It is downloaded only when neither the installed copy nor the `jcode` on `PATH` is already exactly that binary. An installed Jcode that is missing or not that binary is replaced on the next update, even when the suite version is current.
- **Targets.** Every target in the pin can be set up fresh or updated. A target missing from the pin cannot be installed.

## macOS

**Fresh setup** requires a complete, pinned stable SAIRN release and the [official Jcode asset](../scripts/jcode-release.json) for the native architecture. It does not discover a new release or compile from source.

**Updates.** On explicit `sairn-init update`, the helper anonymously checks `GET https://api.github.com/repos/agentofreef/sairn-skill/releases/latest`.
- Only a published, non-draft, non-prerelease `runtime-v<version>` with stable SemVer is eligible.
- The helper compares that release with a verified local suite before downloading packages.
- These outcomes are distinct:
  - the installed version is equal;
  - the installed version is ahead;
  - no stable release is published.
- An API failure or invalid release data means the check did not complete.

Neither platform builds, re-signs, or repackages Jcode.

Linux and WSL are not supported for the full suite. [SAIRN Web](https://social.foundry-router.online) needs no local installation.
