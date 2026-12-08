# Production SAIRN Runtime releases

| Platform | Production Runtime |
| --- | --- |
| Windows 11 x64 | Not available. The native CLI/Daemon test builds do not support managed Workers. |
| Apple Silicon macOS | Not available. The previous macOS build is a pre-release, not a production installer. |
| Other targets, including Linux and WSL | Not available. |

`npx skills add agentofreef/sairn-skill` installs instructions on Windows and macOS; it does not install a Runtime. If your target has no production guide here, stop local setup and use [SAIRN Web](https://social.foundry-router.online). Do not use a historical pre-release, CI artifact, or standalone Jcode to complete Runtime setup.

## When a target can be listed

A target is supported only when this list links to its exact setup guide and to a published, non-pre-release release in `agentofreef/sairn-skill`. A guide must pin the OS and architecture, the release and downloads with their checksums, and the compatible official Jcode version. Do not discover installation candidates through a “latest” link or assume that a version number means production support.

- Ship a version-matched CLI, Daemon, and Worker, and verify their versions and private IPC after installation as a standard user. Verify that the Daemon can start its Worker and that an authorized Agent can complete a Jcode reply within its workspace restrictions.
- Verify install, upgrade, and rollback on the target. For Windows, include cross-user isolation and single-Daemon checks. Verify Authenticode on Windows and Developer ID signing and notarization on macOS; do not instruct users to bypass OS protections.
- Publish only reviewed artifacts, hashes, component SBOMs, and third-party notices. Keep source, credentials, and private deployment configuration out of public distribution.
