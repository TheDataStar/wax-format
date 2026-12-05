#!/usr/bin/env bash
# Browser check of the converter's window: builds the development server,
# starts it on a fresh data folder, and drives the real page with Playwright
# against a small made-up website served by e2e.mjs itself.
#
#   crates/wss-desktop/tests/ui-e2e/run.sh            # checks only
#   SHOTS=/some/folder crates/wss-desktop/tests/ui-e2e/run.sh   # and screenshots
#
# Needs Node with Playwright and a Chromium it can launch, and ffmpeg to make
# the small real video and sound file the site plays.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../.." && pwd)"
cargo build -q --manifest-path "$root/Cargo.toml" -p wss-desktop --example studio_dev
data="$(mktemp -d)"
port="${PORT:-8765}"
mkdir -p "$data/drive" "$data/media"
ffmpeg -v error -y -f lavfi -i testsrc=duration=4:size=854x480:rate=25 -c:v libvpx -b:v 1M "$data/media/nest.webm"
ffmpeg -v error -y -f lavfi -i sine=frequency=440:duration=3 -c:a libopus "$data/media/song.ogg"
# a book whose copyright page states its licence, and a ZIM that states none
python3 - "$data/media/garden.epub" <<'PY'
import sys, zipfile
z = zipfile.ZipFile(sys.argv[1], "w")
z.writestr(zipfile.ZipInfo("mimetype"), "application/epub+zip")
z.writestr("META-INF/container.xml", '<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>')
z.writestr("OEBPS/content.opf", '<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">urn:uuid:garden-1</dc:identifier><dc:title>The Seed Saver</dc:title><dc:creator>Ada Writer</dc:creator><dc:language>en</dc:language></metadata><manifest><item id="c0" href="copyright.xhtml" media-type="application/xhtml+xml"/><item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c0"/><itemref idref="c1"/></spine></package>')
z.writestr("OEBPS/copyright.xhtml", '<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Copyright</title></head><body><p>© 2024 Ada Writer.</p><p>This book is shared under the Creative Commons Attribution-ShareAlike 4.0 licence.</p></body></html>')
z.writestr("OEBPS/one.xhtml", '<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>Saving seeds</title></head><body><h1>Saving seeds</h1><p>Dry them first.</p></body></html>')
z.close()
PY
WSS_DEV_PICK_EPUB="$data/media/garden.epub" WSS_DEV_PICK_ZIM="$root/crates/zim2wax/tests/fixtures/small-ns6.1.zim|$root/crates/zim2wax/tests/fixtures/small-ns5.zim" \
WSS_DEV_PICK_FOLDER="$data/drive" "$root/target/debug/examples/studio_dev" "$data/app" "$port" 2>"$data/server.log" &
server=$!
trap 'kill $server 2>/dev/null; rm -rf "$data"' EXIT
for _ in $(seq 50); do curl -sf "http://127.0.0.1:$port/" >/dev/null && break; sleep 0.1; done
# the crawl talks to 127.0.0.1 directly; keep any proxy out of the browser too
env -u HTTP_PROXY -u HTTPS_PROXY -u http_proxy -u https_proxy PORT="$port" MEDIA="$data/media" node "$here/e2e.mjs"
