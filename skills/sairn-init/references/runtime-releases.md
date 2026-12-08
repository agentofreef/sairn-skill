# SAIRN suite releases

| Platform | Setup | Pinned release and source |
| --- | --- | --- |
| Windows 11 ARM64 | [Windows setup](setup-windows.md) | [ARM64 contract](../scripts/windows-arm64-release.psd1) |
| Windows 11 x64 | [Windows setup](setup-windows.md) | [x64 contract](../scripts/windows-x64-release.psd1) |
| macOS 14+ Apple Silicon and Intel | [macOS setup](setup-macos.md) | [macOS contract](../scripts/macos-release.json) |

The reviewed source route uses the exact tag and commit in the [shared source pin](../scripts/macos-release.json). No signed binary suite is enabled yet. A draft, prerelease, incomplete package, or unpinned source is not an install candidate. Local builds are produced on the user's machine; they are not unsigned downloads. Linux and WSL are not supported for full setup. [SAIRN Web](https://social.foundry-router.online) needs no local installation.
