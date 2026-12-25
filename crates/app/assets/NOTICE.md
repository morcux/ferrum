# Bundled third-party assets

Used only when Visual Studio Code is not installed. Regenerate with
`cargo run -p app -- --export-assets crates/app/assets`.

| File | Source | License |
|---|---|---|
| `codicon.ttf`, `codicons.json` | [microsoft/vscode-codicons](https://github.com/microsoft/vscode-codicons) | CC BY 4.0 (font), MIT (code) |
| `seti.ttf`, `vs-seti-icon-theme.json` | [jesseweed/seti-ui](https://github.com/jesseweed/seti-ui) via VS Code `theme-seti` | MIT |
| `languages.json` | VS Code built-in extensions (`contributes.languages`) | MIT |
| `theme-dark-modern.json` | VS Code built-in "Dark Modern" theme | MIT |

Codicons © Microsoft Corporation, licensed under CC BY 4.0
(https://creativecommons.org/licenses/by/4.0/). `seti.ttf` is converted from
the WOFF in VS Code; glyphs unchanged. Seti UI © 2014 Jesse Weed.

## App icon lettering

The "Fe" outlines in `crates/app/src/icon.rs` are glyphs of JetBrains Mono
Regular, Copyright 2020 The JetBrains Mono Project Authors
(https://github.com/JetBrains/JetBrainsMono), licensed under the SIL Open
Font License 1.1.
