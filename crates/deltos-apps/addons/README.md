# Example add-on manifests (drafts)

Worked examples of the add-on format (`docs/base-addons-admin.md` §5), used by
the tests. **None of these is a shipped add-on yet**: each floor is `open` or
`provisional` exactly as the docs hold it, and nothing here was measured on a
box. A real add-on bundle carries its manifest, its compose file and its icon,
signed (§7).

| File | What | Source of its numbers |
|---|---|---|
| `platform.toml` | G1 orchestrator + G2 reverse proxy, which every compose add-on stands on | contract §6 row "G1 + G2" (provisional) |
| `media-hub.toml` | H2 Video and music (DeltOS's own app, `crates/deltos-media`): **the first real add-on's manifest**, carried by `system/addons/media-hub/build.sh` | measured on the emulated box, provisional (`docs/media-hub.md` §5) |
| `books.toml` | H11 Books (DeltOS's own app, `crates/deltos-books`), carried by `system/addons/books/build.sh`; reads drive folders given as books (`run.folders`) | open until measured on the emulated box (`docs/books.md` §7) |
| `wiki.toml` | H6 Wiki (DeltOS's own app, `crates/deltos-wiki`), carried by `system/addons/wiki/build.sh` | open until measured on the emulated box (`docs/wiki.md` §5) |
| `mail.toml` | H9 Email (DeltOS's own app, `crates/deltos-mail`; hub mail only, no SMTP), carried by `system/addons/mail/build.sh` | open until measured on the emulated box (`docs/mail.md` §11) |
