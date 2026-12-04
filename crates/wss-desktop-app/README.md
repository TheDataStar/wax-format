# Wax Service Shell for the desktop (the window)

Capture websites and convert ZIM files, EPUB books, PDFs and folders of web
pages into `.wax` packs for DeltOS, watch each capture as it happens, and
look through the pack the way a DeltOS box will show it. Everything it does
lives in [`crates/wss-desktop`](../wss-desktop) (tested there); this crate is
the Tauri window. Design: [`docs/converter-app.md`](../../docs/converter-app.md).

It is **not** a workspace member, so `cargo test --workspace` never needs a
web view. Build it from this folder. Platform needs are the Delt reader's
([`crates/delt-desktop-app/README.md`](../delt-desktop-app/README.md)).

```bash
cd crates/wss-desktop-app
cargo run                         # debug window
cargo build --release             # ./target/release/wax-service-shell
```

Its data lives in the operating system's app-data folder for `lan.deltos.wss`:
`projects/` (each pack's recipe and last build reports) and `library/`
(finished packs, and the preview reader's own files).

* `src/main.rs`: one `call` command forwarded to `Studio::call`, the file and
  folder dialogs, and the `deltpack:` scheme for previews.
* The page is `../wss-desktop/ui/`, shared with the development server.
* Previews load in a sandboxed frame from their own `deltpack:` host and
  cannot call any command (`capabilities/default.json`).
