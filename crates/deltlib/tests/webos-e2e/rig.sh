#!/usr/bin/env bash
# A whole box on this machine for the WebOS browser checks (docs/webos.md §8):
# the real identityd, the box's own certificates, deltd on ports 80 and 443,
# and three small packs built by wss. Run as root (ports 80/443, and identityd
# trusts uid 0 as deltd here: --deltd-uid, tests only).
#
#   rig.sh DIR        build packs, start everything, write DIR/state.json
#   rig.sh DIR stop   stop what the first call started
#
# Then: node e2e.mjs DIR  (Playwright; maps *.lan to the rig's address itself).
set -euo pipefail
DIR=$(realpath -m "${1:?usage: rig.sh DIR [stop]}")
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../../../.." && pwd)
BIN="$ROOT/target/release"
# A request from 127.0.0.1 is the box's own screen (the kiosk), so visitors'
# devices are played from this machine's own non-loopback address.
ADDR=${RIG_ADDR:-$(hostname -I 2>/dev/null | awk '{print $1}')}
ADDR=${ADDR:-127.0.0.1}

if [ "${2:-}" = stop ]; then
  for p in deltd identityd; do [ -f "$DIR/$p.pid" ] && kill "$(cat "$DIR/$p.pid")" 2>/dev/null || true; done
  exit 0
fi

cargo build --release -q -p deltlib -p deltos-identity -p deltos-tls -p wss-core --bins --manifest-path "$ROOT/Cargo.toml"
mkdir -p "$DIR"/{packs,b4,deltd,id,ca,tls,src}
for p in deltd identityd; do [ -f "$DIR/$p.pid" ] && kill "$(cat "$DIR/$p.pid")" 2>/dev/null || true; done
sleep 0.3
# every run is a fresh box: no people, sessions or personal data left over
rm -rf "$DIR"/deltd "$DIR"/id "$DIR"/admin-password "$DIR"/state.json && mkdir -p "$DIR"/deltd "$DIR"/id

# --- three small packs: English (open to guests), English, French ---
python3 -I "$HERE/make-sources.py" "$DIR/src"
build() { # name folder lang version uuid [guest]
  local out="$DIR/packs/$1.wax"
  [ -f "$out" ] && return 0
  local recipe=()
  if [ "${6:-}" = guest ]; then printf '[pack]\nguest_accessible = true\n' > "$DIR/src/$1.toml"; recipe=(--recipe "$DIR/src/$1.toml"); fi
  "$BIN/wss" convert "$DIR/src/$2" -o "$out" "${recipe[@]}" --category reference --min-ram-bytes 67108864 \
    --min-storage-bytes 1048576 --arch any --name "$3" --version "$5" --license CC0-1.0 --attribution "DeltOS test pages" \
    --languages "$4" --created-at 1764000000 >/dev/null
}
build solar solar "The Solar System" en 2026.11.1 guest
build rivers rivers "Rivers of the World" en 2026.11.1
build volcans volcans "Les volcans" fr 2026.11.1

# --- the box's certificates (its own CA, name-constrained to deltos.lan) ---
"$BIN/deltos-tls-provision" --ca-dir "$DIR/ca" --tls-dir "$DIR/tls" --key-group root >/dev/null

# --- identityd, and the first admin ---
"$BIN/deltos-identity-provision" --dir "$DIR/id" --display-name "Ms Reyes" --sign-in-name admin \
  | sed -n 's/^Password, shown this once and never stored: //p' > "$DIR/admin-password"
"$BIN/deltos-identityd" --dir "$DIR/id" --socket "$DIR/identityd.sock" --deltd-uid 0 --shelld-uid 0 \
  >"$DIR/identityd.log" 2>&1 & echo $! > "$DIR/identityd.pid"
for _ in $(seq 50); do [ -S "$DIR/identityd.sock" ] && break; sleep 0.1; done

# --- deltd: plain HTTP for visitors, HTTPS for admins and teachers ---
"$BIN/deltd" --packs "$DIR/packs" --catalog-dir "$DIR/b4" --state-dir "$DIR/deltd" --webos-host home.deltos.lan \
  --identity-socket "$DIR/identityd.sock" --listen $ADDR:80 --tls-listen $ADDR:443 --tls-cert-dir "$DIR/tls" \
  >"$DIR/deltd.log" 2>&1 & echo $! > "$DIR/deltd.pid"
for _ in $(seq 100); do curl -s -o /dev/null --noproxy '*' --resolve home.deltos.lan:80:$ADDR http://home.deltos.lan/ && break; sleep 0.1; done

# --- people: a teacher, two students with sign-in cards, a guest card ---
python3 -I "$HERE/setup.py" "$DIR" "$ADDR"
echo "rig ready in $DIR"
