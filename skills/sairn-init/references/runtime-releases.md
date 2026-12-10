# SAIRN suite releases

| Platform | Fresh setup pin |
| --- | --- |
| [Windows 11 ARM64](setup-windows.md) | [Windows ARM64 setup status](../scripts/windows-arm64-release.psd1) |
| [Windows 11 x64](setup-windows.md) | [Windows x64 setup status](../scripts/windows-x64-release.psd1) |
| [macOS 14+ Apple Silicon and Intel](setup-macos.md) | [macOS setup status](../scripts/macos-release.json) |

Fresh setup still requires a complete, pinned stable SAIRN release and the compatible [official Jcode asset](../scripts/jcode-release.json) for the native architecture. It does not discover a new release or compile from source. Publishing binaries does not enable fresh setup pins or establish that an update passes native OS checks.

On explicit `sairn-init update`, the helper anonymously checks `GET https://api.github.com/repos/agentofreef/sairn-skill/releases/latest`. Only a published, non-draft, non-prerelease `runtime-v<version>` with stable SemVer is eligible. GitHub's Latest designation selects the candidate; the helper does not search for older alternatives. It compares the candidate to a verified local suite before downloading packages. On Windows, if there is no verified suite, the same command can install that release without replacing a legacy copy. Equal, local ahead, and no published stable release are distinct no-change outcomes. API failures or invalid release data mean the check did not complete; a newer release with missing or rejected native assets is unavailable, not evidence that the local suite is current.

For a newer suite, the helper verifies exact tagged assets against GitHub's SHA-256 digests. Windows also requires the digest-verified `sairn-release.json` for installed Desktop checks and Jcode identity; older releases without it are not eligible. Only the exact, enabled, approved source tag and commit SHA may be built as a fallback, and only for the same selected version. That source must pin the same official Jcode asset as the Skill. Neither route builds, re-signs, or repackages Jcode; both preserve its original download marking and enforce normal OS policy and configured signer pins. Building from source cannot fix an OS block on upstream Jcode. Linux and WSL are not supported for the full suite. [SAIRN Web](https://social.foundry-router.online) needs no local installation.
