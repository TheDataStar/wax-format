#!/bin/sh
# Build the Messages add-on bundle (docs/messages.md) for one box
# architecture, unsigned:
#
#   system/addons/messages/build.sh ARCH OUTDIR
#
# ARCH is arm64 or amd64. Writes OUTDIR/messages-<version>.deltos-addon.
# Sign it with the add-on key afterwards (minisign -S -m FILE); until that
# key exists a real box installs no add-on (docs/addon-platform.md §13).
#
# Needs: Rust with the <arch>-unknown-linux-musl target (the app is one
# static program), a C compiler for that target (SQLite is built in: set
# CC_<target> to musl-gcc, or to clang with a musl sysroot, e.g. the
# headers and libc.a of Ubuntu's musl-dev:arm64) and Python 3. Nothing is downloaded: the bundle holds only
# DeltOS's own program.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../../.." && pwd)
ARCH=${1:?ARCH (arm64 or amd64)}; OUT=${2:?OUTDIR}
case "$ARCH" in
arm64) RT=aarch64-unknown-linux-musl; export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=${CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER:-rust-lld} ;;
amd64) RT=x86_64-unknown-linux-musl ;;
*) echo "build.sh: ARCH is arm64 or amd64" >&2; exit 2 ;;
esac
MANIFEST=$ROOT/crates/deltos-apps/addons/messages.toml
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$MANIFEST" | head -1)
mkdir -p "$OUT"
B=$OUT/messages-$VERSION.$ARCH; rm -rf "$B"; mkdir -p "$B/images"

# the app: one static program in an image of its own
(cd "$ROOT" && cargo build --release --locked -p deltos-messages --target "$RT")
python3 "$HERE/../static-image.py" "$ROOT/target/$RT/release/deltos-messages" "$ARCH" /deltos-messages "$B/images/messages.oci.tar"

cp "$MANIFEST" "$B/deltos-app.toml"
cp "$HERE/compose.yaml" "$HERE/icon.svg" "$B/"
{
    echo "Messages (deltos-messages) is DeltOS's own program, Apache-2.0."
    echo
    echo "It is built from these crates, each under its own licence:"
    (cd "$ROOT" && cargo metadata --locked --format-version 1 --filter-platform "$RT" 2>/dev/null) | python3 -c '
import json, sys
m = json.load(sys.stdin)
pk = {p["id"]: p for p in m["packages"]}
nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
root = [p["id"] for p in m["packages"] if p["name"] == "deltos-messages"][0]
seen, todo = set(), [root]
while todo:
    i = todo.pop()
    if i in seen: continue
    seen.add(i)
    todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
for i in sorted(seen, key=lambda i: pk[i]["name"]):
    p = pk[i]
    if p["name"] != "deltos-messages":
        print("  %s %s: %s" % (p["name"], p["version"], p.get("license") or "see its source"))
'
} > "$B/LICENCE"
python3 "$HERE/../make-bundle.py" "$B" "$OUT/messages-$VERSION.deltos-addon"
ls -l "$OUT/messages-$VERSION.deltos-addon"
