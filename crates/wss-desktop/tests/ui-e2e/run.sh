#!/usr/bin/env bash
# Browser check of the converter's window: builds the development server,
# starts it on a fresh data folder, and drives the real page with Playwright
# against a small made-up website served by e2e.mjs itself.
#
#   crates/wss-desktop/tests/ui-e2e/run.sh            # checks only
#   SHOTS=/some/folder crates/wss-desktop/tests/ui-e2e/run.sh   # and screenshots
#
# Needs Node with Playwright and a Chromium it can launch.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../.." && pwd)"
cargo build -q --manifest-path "$root/Cargo.toml" -p wss-desktop --example studio_dev
data="$(mktemp -d)"
port="${PORT:-8765}"
mkdir -p "$data/drive"
WSS_DEV_PICK_FOLDER="$data/drive" "$root/target/debug/examples/studio_dev" "$data/app" "$port" 2>"$data/server.log" &
server=$!
trap 'kill $server 2>/dev/null; rm -rf "$data"' EXIT
for _ in $(seq 50); do curl -sf "http://127.0.0.1:$port/" >/dev/null && break; sleep 0.1; done
# the crawl talks to 127.0.0.1 directly; keep any proxy out of the browser too
env -u HTTP_PROXY -u HTTPS_PROXY -u http_proxy -u https_proxy PORT="$port" node "$here/e2e.mjs"
