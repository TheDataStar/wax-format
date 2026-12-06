# Wax Service Shell for the desktop (the window)

Capture websites and convert ZIM files, EPUB books, PDFs and folders of web
pages into `.wax` packs for DeltOS, watch each capture as it happens, and
look through the pack the way a DeltOS box will show it. Everything it does
lives in [`crates/wss-desktop`](../wss-desktop) (tested there); this crate is
the Tauri window. Design: [`docs/converter-app.md`](../../docs/converter-app.md).

## Installing it

**Download it from the latest release:**
<https://github.com/TheDataStar/wax-format/releases/latest>. Plain
step-by-step instructions for each system, and a first pack from a small
Wikipedia file: [`docs/install-converter.md`](../../docs/install-converter.md).

Installers are built on GitHub by `.github/workflows/converter-app.yml`
(Actions → *Converter app installers* → *Run workflow*, or a `wss-v*` tag,
which also publishes the Release). Each run keeps them for 30 days at the
bottom of its page as well:

| Computer | Download | Then |
|---|---|---|
| Windows 10 or 11 | `wax-service-shell-windows` (`.msi` or `-setup.exe`) | Run it. Windows may say it "protected your PC", because the app is not signed with a Microsoft certificate yet: choose *More info* → *Run anyway*. |
| Mac (Apple silicon or Intel) | `wax-service-shell-macos` (`.dmg`) | Open it and drag the app to Applications. The first time, the Mac says it can't check the developer, since there is no Apple certificate yet: open *System Settings* → *Privacy & Security* and choose *Open Anyway* (or right-click the app → *Open*). |
| Linux | `wax-service-shell-linux` (`.deb`, or an `.AppImage` to run as it is) | `sudo apt install ./Wax*Service*Shell*.deb`, or make the AppImage executable and run it. |

Signing with an Apple and a Microsoft certificate (so neither warning
appears) needs accounts with them; that is not decided here.

## Building it yourself

It is **not** a workspace member, so `cargo test --workspace` never needs a
web view. Build it from this folder. Platform needs are the Delt reader's
([`crates/delt-desktop-app/README.md`](../delt-desktop-app/README.md)).

```bash
cd crates/wss-desktop-app
cargo run                         # debug window
cargo build --release             # ./target/release/wax-service-shell
npx @tauri-apps/cli@2 build       # installers in ./target/release/bundle/
```

Its data lives in the operating system's app-data folder for `lan.deltos.wss`:
`projects/` (each pack's recipe and last build reports) and `library/`
(finished packs, and the preview reader's own files).

* `src/main.rs`: one `call` command forwarded to `Studio::call`, the file and
  folder dialogs, and the `deltpack:` scheme for previews.
* The page is `../wss-desktop/ui/`, shared with the development server.
* Previews load in a sandboxed frame from their own `deltpack:` host and
  cannot call any command (`capabilities/default.json`).
