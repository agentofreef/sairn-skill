# SAIRN suite releases

| Platform | Setup and update |
| --- | --- |
| [Windows 11 ARM64 and x64](setup-windows.md) | `scripts/install-windows.cjs` |
| [macOS 14+ Apple Silicon and Intel](setup-macos.md) | `scripts/install-macos.sh` |

The Skill's [`release-pin.json`](../scripts/release-pin.json) is the only install input for fresh setup and updates on both platforms. It names the suite version and each package's name, size, and SHA-256 for every target.

- **Downloads.** Packages download from `https://social.foundry-router.online/release/<version>/`. If that fails, they download from `https://github.com/agentofreef/sairn-skill/releases/download/runtime-v<version>/`. Neither location involves the GitHub API.
- **Updates.** `sairn update` (or the `sairn-init update` Skill request on older CLIs) refreshes the installed SAIRN Skills first, then checks their pin against `main`. `sairn update --check` only compares this CLI to the published pin; it does not refresh or install anything.
- **Jcode.** Jcode is a dependency, and the Worker runs any Jcode build. A Jcode that is already installed and runs is used as it is: on macOS the one the login shell finds (or `~/.local/bin/jcode`), on Windows the SAIRN bin's copy or the `jcode` on `PATH`, copied into the SAIRN bin. Only when there is none, or SAIRN's own copy no longer runs, is the pinned official release in [`jcode-release.json`](../scripts/jcode-release.json) installed. It downloads from the SAIRN release site's copy at `https://social.foundry-router.online/release/jcode/<tag>/`, then from Jcode's own GitHub release, checked against the pinned size and SHA-256 (on macOS, also the extracted executable's).
- **Targets.** Every target in the pin can be set up fresh or updated. A target missing from the pin cannot be installed.
- **macOS signatures.** Setup checks SAIRN's macOS packages and Jcode with `codesign`; a `macosTeamId` in the pin also requires that Developer ID team. It adds no download marking (quarantine) to the files it installs.

Neither platform builds, re-signs, or repackages Jcode.

Linux and WSL are not supported for the full suite. [SAIRN Web](https://social.foundry-router.online) needs no local installation.
