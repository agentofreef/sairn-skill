# SAIRN suite releases

| Platform | Setup | Binary release status |
| --- | --- | --- |
| Windows 11 ARM64 | [Windows setup](setup-windows.md) | [Disabled](../scripts/windows-arm64-release.psd1): clean installation and replacement update are not verified under normal Windows policy. |
| Windows 11 x64 | [Windows setup](setup-windows.md) | [Disabled](../scripts/windows-x64-release.psd1): native acceptance is pending. |
| macOS 14+ Apple Silicon and Intel | [macOS setup](setup-macos.md) | [Disabled](../scripts/macos-release.json): the current official Jcode CLI does not pass the macOS setup policy check with its download marking. |

The Skills and source are available. Full installations and upgrades through `sairn-init`, including automatic source fallback, are not enabled yet. Standard Skill setup requires a complete stable SAIRN release and the compatible [official Jcode release asset](../scripts/jcode-release.json) for the native architecture. Both are pinned by SHA-256. SAIRN does not build, re-sign or redistribute Jcode. Configured signer pins and normal OS checks still apply. Setup does not use drafts, prereleases, partial packages or local compilers.

`sairn-init update` reads the approved versions from the refreshed Skills. When enabled, source fallback uses the exact tag and commit in the [shared source pin](../scripts/macos-release.json), at the same version as the release when one is pinned. It requires that checked-out SAIRN source to pin the same official Jcode asset as the installed Skill. A source tag is not a binary release, and building from source cannot fix an OS block on the official Jcode binary. The helper never builds Jcode or follows an unpinned branch. Linux and WSL are not supported for the full suite. [SAIRN Web](https://social.foundry-router.online) needs no local installation.
