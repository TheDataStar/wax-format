#!/bin/sh
# Build the Video and music add-on bundle (docs/media-hub.md) for one box
# architecture, unsigned:
#
#   system/addons/media-hub/build.sh ARCH OUTDIR
#
# ARCH is arm64 or amd64. Writes OUTDIR/media-hub-<version>.deltos-addon.
# Sign it with the add-on key afterwards (minisign -S -m FILE); until that
# key exists a real box installs no add-on (docs/addon-platform.md §13).
#
# Needs: Rust with the <arch>-unknown-linux-musl target (the door is one
# static program), Python 3, and the internet to Docker Hub for Jellyfin's
# image (fetched by the digest in images.lock, checked as it comes). Nothing
# downloaded is run.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../../.." && pwd)
ARCH=${1:?ARCH (arm64 or amd64)}; OUT=${2:?OUTDIR}
case "$ARCH" in
arm64) RT=aarch64-unknown-linux-musl; export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=${CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER:-rust-lld} ;;
amd64) RT=x86_64-unknown-linux-musl ;;
*) echo "build.sh: ARCH is arm64 or amd64" >&2; exit 2 ;;
esac
MANIFEST=$ROOT/crates/deltos-apps/addons/media-hub.toml
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$MANIFEST" | head -1)
mkdir -p "$OUT"
B=$OUT/media-hub-$VERSION.$ARCH; rm -rf "$B"; mkdir -p "$B/images"

# the door: one static program in an image of its own
(cd "$ROOT" && cargo build --release --locked -p deltos-media-door --target "$RT")
python3 "$HERE/../static-image.py" "$ROOT/target/$RT/release/deltos-media-door" "$ARCH" /deltos-media-door "$B/images/door.oci.tar"

# Jellyfin by digest; kept between builds, the digests checked again
grep -v '^#' "$HERE/images.lock" | while read -r name ref _; do
    [ -n "$name" ] || continue
    cache=$OUT/cache/$name-$(echo "$ref" | sed 's/.*sha256://' | cut -c1-16)-$ARCH.oci.tar
    mkdir -p "$OUT/cache"
    [ -f "$cache" ] || python3 -I "$HERE/../fetch-image.py" "$ref" "$ARCH" "$cache"
    cp "$cache" "$B/images/$name.oci.tar"
done

cp "$MANIFEST" "$B/deltos-app.toml"
cp "$HERE/compose.yaml" "$HERE/icon.svg" "$B/"
{
    cat "$HERE/LICENCE.head"
    echo
    echo "deltos-media-door (DeltOS's own door, Apache-2.0) is built from these crates:"
    (cd "$ROOT" && cargo metadata --locked --format-version 1 --filter-platform "$RT" 2>/dev/null) | python3 -c '
import json, sys
m = json.load(sys.stdin)
pk = {p["id"]: p for p in m["packages"]}
nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
root = [p["id"] for p in m["packages"] if p["name"] == "deltos-media-door"][0]
seen, todo = set(), [root]
while todo:
    i = todo.pop()
    if i in seen: continue
    seen.add(i)
    todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
for i in sorted(seen, key=lambda i: pk[i]["name"]):
    p = pk[i]
    if p["name"] != "deltos-media-door":
        print("  %s %s: %s" % (p["name"], p["version"], p.get("license") or "see its source"))
'
} > "$B/LICENCE"
python3 "$HERE/../make-bundle.py" "$B" "$OUT/media-hub-$VERSION.deltos-addon"
ls -l "$OUT/media-hub-$VERSION.deltos-addon"
