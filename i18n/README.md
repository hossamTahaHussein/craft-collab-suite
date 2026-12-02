# Interface translations

WordCraft's interface catalogues (`wordcraft.tsv`, plus the shared `common.tsv`) for each
language, copied from [storytold/craft-i18n](https://github.com/storytold/craft-i18n) at commit
`e56d26244bbac099bfd42e23fb12f78a4be418a7` (the revision in `craft-i18n.rev`), with the suite's own strings (co-editing, the Assistant, right to left) added at the end of each `wordcraft.tsv`, under the MIT License or the Apache License 2.0 (`LICENSE-MIT`, `LICENSE-APACHE`
here). The build embeds them (`crates/ui-egui/build.rs`); `CRAFT_I18N_DIR` still points it at
another craft-i18n checkout. Strings missing from a catalogue show in English.

`language-data/` is craft-i18n's Language data at the same commit, unchanged: the spelling word
lists and hyphenation patterns `craft-proof` embeds, each under its own licence (see
`language-data/README.md` and `language-data/licences/`), and the manifest of the downloadable
Language packs. `.cargo/config.toml` sets `CRAFT_I18N_DIR` to this folder for every build.
