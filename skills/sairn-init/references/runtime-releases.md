# SAIRN suite releases

| Platform | Setup and update |
| --- | --- |
| [Windows 11 ARM64 and x64](setup-windows.md) | `scripts/install-windows.cjs` |
| [macOS 14+ Apple Silicon and Intel](setup-macos.md) | `scripts/install-macos.sh` |

The Skill's [`release-pin.json`](../scripts/release-pin.json) is the only install input for fresh setup and updates on both platforms. It names the suite version and each package's name, size, and SHA-256 for every target.

- **Downloads.** Packages download from `https://social.foundry-router.online/release/<version>/`. If that fails, they download from `https://github.com/agentofreef/sairn-skill/releases/download/runtime-v<version>/`. Neither location involves the GitHub API.
- **Updates.** `sairn-init update` refreshes the Skills first, so the pin it reads is the newest one published on `main`. It then checks that against the pin on `main`.
- **Jcode.** Jcode is the pinned official release in [`jcode-release.json`](../scripts/jcode-release.json). It downloads from the SAIRN release site's copy at `https://social.foundry-router.online/release/jcode/<tag>/`, then from Jcode's own GitHub release, and both are checked against the pinned size and SHA-256 (on macOS, also the extracted executable's). It is downloaded only when the installed copy (on Windows, also the `jcode` on `PATH`) is not already exactly that binary. An installed Jcode that is missing or not that binary is replaced on the next update, even when the suite version is current.
- **Targets.** Every target in the pin can be set up fresh or updated. A target missing from the pin cannot be installed.
- **macOS signatures.** Setup checks SAIRN's macOS packages and Jcode with `codesign`; a `macosTeamId` in the pin also requires that Developer ID team. It adds no download marking (quarantine) to the files it installs.

Neither platform builds, re-signs, or repackages Jcode.

Linux and WSL are not supported for the full suite. [SAIRN Web](https://social.foundry-router.online) needs no local installation.
