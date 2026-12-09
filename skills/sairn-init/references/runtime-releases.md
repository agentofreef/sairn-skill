# SAIRN suite releases

| Platform | Setup | Pinned release and source |
| --- | --- | --- |
| Windows 11 ARM64 | [Windows setup](setup-windows.md) | [ARM64 contract](../scripts/windows-arm64-release.psd1) |
| Windows 11 x64 | [Windows setup](setup-windows.md) | [x64 contract](../scripts/windows-x64-release.psd1) |
| macOS 14+ Apple Silicon and Intel | [macOS setup](setup-macos.md) | [macOS contract](../scripts/macos-release.json) |

No stable binary suite is enabled yet. Standard Skill setup requires a complete stable release with the prebuilt, signed SAIRN Jcode. It does not use drafts, prereleases, partial packages or local compilers.

`sairn-init update` gets its newest approved versions from these pins when you refresh the Skills. The source fallback uses the exact tag and commit in the [shared source pin](../scripts/macos-release.json), at the same version as the signed target when one is pinned. It also requires a downloadable signed Jcode asset pinned for that platform and architecture; an empty `source.jcode` means the fallback is not enabled. It never builds Jcode or follows an unpinned branch. Linux and WSL are not supported for the full suite. [SAIRN Web](https://social.foundry-router.online) needs no local installation.
