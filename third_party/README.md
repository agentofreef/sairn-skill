# Third-party source in this repository

- The historical Jcode patches apply to [Jcode 1.4.0](https://github.com/1jehuang/jcode/tree/bd3c2a49736bae1c603835f88a82d952dcf20bb1). Current installs use any Jcode that is already installed and download the [pinned official Jcode release](../skills/sairn-init/scripts/jcode-release.json) separately only when there is none. Agent Kit does not build or re-sign Jcode; the SAIRN release site keeps an unmodified copy of the pinned assets with Jcode's license. See the [upstream MIT license](JCODE-LICENSE.txt).
- The Desktop bundle includes KaTeX font assets from its npm dependencies. Their [SIL Open Font License notice](../desktop-tauri/src-tauri/licenses/OFL-KaTeX.txt) is included with the app.

These notices cover the indicated third-party material only. See the [release checklist](../docs/releasing.md#acceptance) for the complete binary distribution inventory.
- The Desktop's AI provider marks (`desktop-tauri/src/provider-logo-data.ts`) are path data from [LobeHub icons](https://github.com/lobehub/lobe-icons) 1.107.0 (`@lobehub/icons-static-svg`). See the [MIT license](LOBE-ICONS-LICENSE.txt). The marks remain their owners' trademarks and only identify the configured provider.
