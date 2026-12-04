# Wax Service Shell for the desktop (`wss-desktop`) — notes

The converter app's core. Design, screens, decisions and stages:
[`docs/converter-app.md`](../../docs/converter-app.md).

* `src/lib.rs` — `Studio`: the one command surface the window calls
  (`Studio::call(cmd, args)`), builds on their own thread, finished packs
  moved into the embedded Delt reader's library for previews.
* `src/project.rs` — projects on disk; the recipe is `wss.toml`, the very
  file `wss --recipe` reads.
* `src/job.rs` — a running build as the window polls it (counters plus only
  the newer rows), observed through `wss_core::progress`.
* `src/options.rs` — the choices the form offers, in plain words; every value
  is from a closed list except the reading-pack preset (docs/converter-app.md
  §3).
* `ui/` — the page (no framework, no build step, tokens from
  `delt_desktop::theme`, icons shared with the WebOS shell).
* `examples/studio_dev.rs` — the page in a browser on 127.0.0.1, for
  screenshots and `tests/ui-e2e/`.

Run it in a browser:

```bash
cargo run -p wss-desktop --example studio_dev -- /tmp/wss-data 8765
# then open http://127.0.0.1:8765/
```
