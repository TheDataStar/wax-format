#!/usr/bin/env bash
# A whole box on this machine for the WebOS browser checks (docs/webos.md §8):
# the real identityd, the box's own certificates, deltd on ports 80 and 443,
# deltos-shelld on a test root (as nobody), and three small packs built by wss.
# Run as root (ports 80/443); identityd trusts uid 0 as deltd here (--deltd-uid,
# tests only).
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
  for p in deltd deltd2 identityd shelld healthd addon; do [ -f "$DIR/$p.pid" ] && kill "$(cat "$DIR/$p.pid")" 2>/dev/null || true; done
  mountpoint -q "$DIR/sh/drives/usb-stick" && umount "$DIR/sh/drives/usb-stick"
  exit 0
fi

mkdir -p "$DIR"
if ! setpriv --reuid=nobody --regid=nogroup --clear-groups test -x "$DIR"; then
  echo "rig.sh: $DIR must be reachable by user nobody (shelld runs as nobody); use a folder under /tmp" >&2; exit 1
fi
cargo build --release -q -p deltlib -p deltos-identity -p deltos-tls -p wss-core -p deltos-shelld -p deltos-net -p deltos-health --bins --manifest-path "$ROOT/Cargo.toml"
cargo build --release -q -p deltos-shelld --example vm_test_addon --manifest-path "$ROOT/Cargo.toml"
mkdir -p "$DIR"/{packs,b4,deltd,id,ca,tls,src}
for p in deltd deltd2 identityd shelld healthd addon; do [ -f "$DIR/$p.pid" ] && kill "$(cat "$DIR/$p.pid")" 2>/dev/null || true; done
sleep 0.3
mountpoint -q "$DIR/sh/drives/usb-stick" && umount "$DIR/sh/drives/usb-stick"
# every run is a fresh box: no people, sessions or personal data left over
rm -rf "$DIR"/deltd "$DIR"/deltd2 "$DIR"/b4 "$DIR"/b4-2 "$DIR"/ca2 "$DIR"/tls2 "$DIR"/id "$DIR"/admin-password "$DIR"/state.json "$DIR"/sh && mkdir -p "$DIR"/deltd "$DIR"/id "$DIR"/sh/{root,drives/usb-stick,net,incoming}

# --- three small packs: English (open to guests), English, French ---
python3 -I "$HERE/make-sources.py" "$DIR/src"
build() { # name folder lang version uuid [guest]
  local out="$DIR/packs/$1.wax"
  rm -f "$out"  # always from the current sources (they take a second)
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
# shelld runs as its own user, as on a box: identityd tells its two callers apart by user
SH_UID=$(id -u nobody)
rm -f "$DIR/identityd.sock"  # a stale socket would end the wait below too early
"$BIN/deltos-identityd" --dir "$DIR/id" --socket "$DIR/identityd.sock" --deltd-uid 0 --shelld-uid "$SH_UID" \
  >"$DIR/identityd.log" 2>&1 & echo $! > "$DIR/identityd.pid"
for _ in $(seq 50); do [ -S "$DIR/identityd.sock" ] && break; sleep 0.1; done
chmod 666 "$DIR/identityd.sock"  # tests only: on a box a group grants this

# --- deltos-shelld, the key holder, on a test root (rule: only deltd may call it).
# A hotspot box's network settings; a "USB stick" to back up to; no pack or
# add-on key, so installs are refused exactly as on a box without one.
printf 'mode=hotspot\ninterface=wlan0\naddress=10.42.0.1/24\nuplink_interface=eth0\nssid=Class 5a library\npassphrase=rig-passphrase-1\ncountry=GB\nchannel=6\n' > "$DIR/sh/net.conf"
"$BIN/deltos-net-provision" "$DIR/sh/net/registry.sqlite" "$DIR/sh/net.conf" >/dev/null
cp "$DIR/packs/"*.wax "$DIR/sh/incoming/" 2>/dev/null || true
echo "not a pack" > "$DIR/sh/incoming/notes.wax"  # a file named like a pack that is not one
# a "USB stick": shelld lists only real mount points as drives
mount -t tmpfs -o size=64m tmpfs "$DIR/sh/drives/usb-stick"
# the base services' manifests, and a stand-in for systemd: this container
# runs none, so "systemctl" answers from a file (the VM recipe checks the real one)
mkdir -p "$DIR/sh/root/usr/lib/deltos/apps"
cp "$ROOT/system/apps/"*.toml "$DIR/sh/root/usr/lib/deltos/apps/"
cat > "$DIR/sh/fake-systemctl" <<'SH'
#!/bin/sh
# show -p ... -- UNIT | restart -- UNIT
state="$(dirname "$0")/restarted"
for u; do unit=$u; done
case "$1" in
  restart) echo "$unit" >> "$state"; exit 0 ;;
  # an add-on's units: written by shelld, nothing runs them here
  enable|disable|daemon-reload|reset-failed) exit 0 ;;
  # power: recorded, never done
  --no-block) echo "$2" >> "$(dirname "$0")/power"; exit 0 ;;
  show)
    n=$(grep -cx "$unit" "$state" 2>/dev/null || true); n=${n:-0}
    # the hotspot froze, and systemd's watchdog stopped it (Track E §23.5)
    if [ "$unit" = deltos-hostapd.service ] && [ "$n" = 0 ]; then a=failed; s=failed; r=watchdog; else a=active; s=running; r=success; fi
    printf 'LoadState=loaded\nActiveState=%s\nSubState=%s\nNRestarts=%s\nMemoryCurrent=%s\nActiveEnterTimestamp=@%s\nResult=%s\nExecMainStatus=0\n' "$a" "$s" "$n" 15728640 "$(date +%s)" "$r"
    exit 0 ;;
esac
exit 1
SH
# drives: a FAT stick and an NTFS drive the kernel calls removable; "mount"
# only records (shelld runs as nobody here), and lsblk then reports it open
cat > "$DIR/sh/fake-lsblk" <<'SH'
#!/bin/sh
d="$(dirname "$0")"
m=$(grep -x 'sdz1' "$d/mounted" 2>/dev/null >/dev/null && printf '"%s/drives/sdz1"' "$d" || printf null)
printf '{"blockdevices":[{"name":"mmcblk0p2","path":"/dev/mmcblk0p2","fstype":"ext4","label":"root","size":31000000000,"rm":false,"hotplug":false,"mountpoints":["/"]},{"name":"sdz1","path":"/dev/sdz1","fstype":"vfat","label":"CLASS USB","size":16008609792,"rm":true,"hotplug":true,"mountpoints":[%s]},{"name":"sdy1","path":"/dev/sdy1","fstype":"ntfs","label":"HOME PC","size":500107862016,"rm":false,"hotplug":true,"mountpoints":[null]}]}\n' "$m"
SH
# "opening" the stick puts what is on it (stick-files/) in its folder, and
# ejecting takes it away again, so the folder is empty as a mount point is
printf '#!/bin/sh\nfor a; do last=$a; done\nd=$(dirname "$0"); basename "$last" >> "$d/mounted"\n[ "$(basename "$last")" = sdz1 ] && [ -d "$d/stick-files" ] && cp -r "$d/stick-files/." "$last/"\nexit 0\n' > "$DIR/sh/fake-mount"
printf '#!/bin/sh\nfor a; do last=$a; done\nn=$(basename "$last"); grep -vx "$n" "$(dirname "$0")/mounted" > "$(dirname "$0")/mounted.new"; mv "$(dirname "$0")/mounted.new" "$(dirname "$0")/mounted"\n[ "$n" = sdz1 ] && find "$last" -mindepth 1 -delete\nexit 0\n' > "$DIR/sh/fake-umount"
mkdir -p "$DIR/sh/stick-files/Lessons" "$DIR/sh/stick-files/Songs" && printf 'webm' > "$DIR/sh/stick-files/Lessons/lesson.webm"
chmod 755 "$DIR/sh/fake-lsblk" "$DIR/sh/fake-mount" "$DIR/sh/fake-umount"
printf '#!/bin/sh\nfor u; do unit=$u; done\necho "2026-11-30T09:00:00+0000 box $unit[1]: started"\necho "2026-11-30T09:00:01+0000 box $unit[1]: ready"\n' > "$DIR/sh/fake-journalctl"
chmod 755 "$DIR/sh/fake-systemctl" "$DIR/sh/fake-journalctl"
# Podman for add-ons (docs/addon-platform.md §14): images "load", nothing runs
cat > "$DIR/sh/fake-podman" <<'SH'
#!/bin/sh
echo "$*" >> "$(dirname "$0")/podman.log"
case "$1" in
  load) echo "Loaded image: localhost/web:latest" ;;
  network) [ "$2" = exists ] && exit 1 ;;
esac
exit 0
SH
chmod 755 "$DIR/sh/fake-podman"
# the clock: timedatectl answers from a file, and "date" only records
cat > "$DIR/sh/fake-timedatectl" <<'SH'
#!/bin/sh
d=$(dirname "$0")
case "$1" in
  show) printf 'Timezone=%s\nNTPSynchronized=no\nNTP=yes\n' "$(cat "$d/timezone" 2>/dev/null || echo UTC)" ;;
  list-timezones) printf 'Africa/Nairobi\nAmerica/Lima\nEurope/Lisbon\nUTC\n' ;;
  set-timezone) echo "$2" > "$d/timezone" ;;
  *) exit 1 ;;
esac
SH
printf '#!/bin/sh\necho "$2" >> "$(dirname "$0")/clock-set"\n' > "$DIR/sh/fake-date"
chmod 755 "$DIR/sh/fake-timedatectl" "$DIR/sh/fake-date"
# the Wi-Fi radios: wlan0 runs the hotspot, wlan1 is a USB adapter that hears
# a school's network; once joined (wpa_supplicant.conf written), it is connected
cat > "$DIR/sh/fake-iw" <<'SH'
#!/bin/sh
d=$(dirname "$0")
case "$1 $3" in
  "dev ") printf 'phy#1\n\tInterface wlan1\n\t\ttype managed\nphy#0\n\tInterface wlan0\n\t\ttype AP\n' ;;
  "dev scan") printf 'BSS 02:00:00:00:02:00(on wlan1)\n\tfreq: 2437\n\tcapability: ESS Privacy (0x0411)\n\tsignal: -48.00 dBm\n\tSSID: Hillside School\n\tRSN:\t * Version: 1\n\t\t * Authentication suites: PSK\nBSS 02:00:00:00:03:00(on wlan1)\n\tfreq: 5180\n\tcapability: ESS (0x0401)\n\tsignal: -72.00 dBm\n\tSSID: Cafe Guest\nBSS 02:00:00:00:04:00(on wlan1)\n\tfreq: 2462\n\tcapability: ESS Privacy (0x0411)\n\tsignal: -60.00 dBm\n\tSSID: Staff Only\n\tRSN:\t * Version: 1\n\t\t * Authentication suites: IEEE 802.1X\n' ;;
  "dev link")
    n=$(sed -n 's/^    # network name: //p' "$d/net/run/wpa_supplicant.conf" 2>/dev/null)
    if [ -n "$n" ]; then
      printf 'state=bound\naddress=192.168.5.23/24\nrouter=192.168.5.1\n' > "$d/net/run/uplink-state"
      printf 'Connected to 02:00:00:00:02:00 (on wlan1)\n\tSSID: %s\n\tfreq: 2437\n\tsignal: -49 dBm\n' "$n"
    else echo "Not connected."; fi ;;
  *) exit 1 ;;
esac
SH
printf '#!/bin/sh\nexit 0\n' > "$DIR/sh/fake-ip"
chmod 755 "$DIR/sh/fake-iw" "$DIR/sh/fake-ip"
# DeltOS's programs as install.sh lays them out (releases/<v>/bin, bin a link),
# and two signed updates on the USB stick with a throwaway update key: one
# newer, one older. A real box has no update key yet and refuses every update.
mkdir -p "$DIR/sh/root/usr/lib/deltos/releases/0.1.0/bin" "$DIR/upd/bin"
ln -sfn releases/0.1.0/bin "$DIR/sh/root/usr/lib/deltos/bin"
for p in deltd deltos-capability deltos-net-render deltos-net-provision deltos-identityd deltos-identity-provision deltos-tls-provision deltos-backup deltos-shelld deltos-pack-check; do
  printf '#!/bin/sh\necho %s\n' "$p" > "$DIR/upd/bin/$p"
done
rm -f "$DIR/upd/update.key" "$DIR/upd/update.pub"
"$BIN/deltos-make-update" --new-key "$DIR/upd/update.key" "$DIR/upd/update.pub"
printf 'Search finds words with accents.\nThe Library opens faster.\n' > "$DIR/upd/notes.txt"
"$BIN/deltos-make-update" --bin-dir "$DIR/upd/bin" --version 0.2.0 --notes-file "$DIR/upd/notes.txt" --key "$DIR/upd/update.key" -o "$DIR/sh/drives/usb-stick/deltos-0.2.0.deltos-update" >/dev/null
"$BIN/deltos-make-update" --bin-dir "$DIR/upd/bin" --version 0.0.9 --key "$DIR/upd/update.key" -o "$DIR/sh/drives/usb-stick/deltos-0.0.9.deltos-update" >/dev/null
# deltd serves the packs from where the key holder keeps them, as on a box
mkdir -p "$DIR/sh/root/var/lib/deltos/packs" && cp "$DIR/packs/"*.wax "$DIR/sh/root/var/lib/deltos/packs/"
# signed add-ons on the stick (a throwaway key): the platform, and an add-on
# with its update, so Box settings can install, update and go back
# and Video and music (docs/media-hub.md), built as for a box
"$ROOT/system/addons/media-hub/build.sh" amd64 "$DIR/mh" >/dev/null
rm -rf "$DIR/addons" && "$BIN/examples/vm_test_addon" "$DIR/addons" /bin/true amd64 --sign "$DIR"/mh/media-hub-*.deltos-addon
# what the box measured about itself, where shelld's fit check reads it
mkdir -p "$DIR/sh/root/var/lib/deltos" && printf '{"schema":1,"profile":"classroom","ram_bytes":4294967296,"storage_bytes":64000000000,"arch":"aarch64","gpu":"none","has_wifi":true,"can_ap":true,"has_rtc":false,"os_ram_bytes":311427072}\n' > "$DIR/sh/root/var/lib/deltos/capability.json"
cp "$DIR/addons"/platform-0.1.0.deltos-addon* "$DIR/addons"/vmweb-0.1.0.deltos-addon* "$DIR/addons"/vmweb-0.2.0.deltos-addon* "$DIR/sh/drives/usb-stick/"
cp "$DIR"/mh/media-hub-*.deltos-addon* "$DIR/sh/drives/usb-stick/"
chown -R nobody "$DIR/sh"
setpriv --reuid=nobody --regid=nogroup --clear-groups "$BIN/deltos-shelld" --socket "$DIR/sh/shelld.sock" --identityd "$DIR/identityd.sock" --action-log "$DIR/sh/actions.log" \
  --deltd-uid 0 --net-registry "$DIR/sh/net/registry.sqlite" --net-settings "$DIR/sh/net/run" --root "$DIR/sh/root" \
  --drives "$DIR/sh/drives" --pack-source incoming="$DIR/sh/incoming" --pack-check "$BIN/deltos-pack-check" \
  --systemctl "$DIR/sh/fake-systemctl" --journalctl "$DIR/sh/fake-journalctl" \
  --lsblk "$DIR/sh/fake-lsblk" --mount "$DIR/sh/fake-mount" --umount "$DIR/sh/fake-umount" \
  --timedatectl "$DIR/sh/fake-timedatectl" --date "$DIR/sh/fake-date" --update-key "$DIR/upd/update.pub" \
  --podman "$DIR/sh/fake-podman" --addon-key "$DIR/addons/addon.pub" \
  --iw "$DIR/sh/fake-iw" --ip "$DIR/sh/fake-ip" --health-db "$DIR/health/health.sqlite" \
  >"$DIR/shelld.log" 2>&1 & echo $! > "$DIR/shelld.pid"
for _ in $(seq 50); do [ -S "$DIR/sh/shelld.sock" ] && break; sleep 0.1; done

# --- what the box measured about itself (contract §9); on a box, deltos-capability writes it ---
printf '{"schema":1,"profile":"classroom","ram_bytes":4294967296,"storage_bytes":64000000000,"arch":"aarch64","gpu":"none","has_wifi":true,"can_ap":true,"has_rtc":false,"os_ram_bytes":311427072}\n' > "$DIR/capability.json"

# --- the box's health history (docs/box-health.md): every second here, not
# every minute, so the browser check sees readings and the services' restarts
mkdir -p "$DIR/health"
"$BIN/deltos-healthd" --db "$DIR/health/health.sqlite" --state "$DIR" --apps "$DIR/sh/root/usr/lib/deltos/apps" \
  --systemctl "$DIR/sh/fake-systemctl" --interval 1 >"$DIR/healthd.log" 2>&1 & echo $! > "$DIR/healthd.pid"

# --- two add-ons deltd is the proxy for (docs/addon-platform.md §8), both a
# stand-in on loopback; on a box deltos-shelld writes this file from what it
# installed. "notes" needs a permission students already hold, so no role
# changes for the check; "vault" only over HTTPS, for admins.
rm -f "$DIR/addon-news"
python3 -I "$HERE/addon.py" 30000 "$DIR/addon-news" >"$DIR/addon.log" 2>&1 & echo $! > "$DIR/addon.pid"
cat > "$DIR/addon-routes.json" <<'ROUTES'
{"schema":1,"apps":[
 {"id":"notes","name":"Class notes","summary":"Notes the class writes together.","host":"notes","port":30000,
  "requires":["progress.view.self"],"secure_only":false,"permissions":["progress.view.self"],"sign_in":"forward_auth","running":true,"notifications":true},
 {"id":"vault","name":"Staff vault","summary":"Files for staff only.","host":"vault","port":30000,
  "requires":["admin.console"],"secure_only":true,"permissions":["admin.console"],"sign_in":"forward_auth","running":true}
]}
ROUTES

# --- deltd: plain HTTP for visitors, HTTPS for admins and teachers ---
"$BIN/deltd" --packs "$DIR/sh/root/var/lib/deltos/packs" --catalog-dir "$DIR/b4" --state-dir "$DIR/deltd" --webos-host home.deltos.lan \
  --identity-socket "$DIR/identityd.sock" --shelld-socket "$DIR/sh/shelld.sock" --listen 0.0.0.0:80 --tls-listen $ADDR:443 --tls-cert-dir "$DIR/tls" --capability "$DIR/capability.json" \
  --health-db "$DIR/health/health.sqlite" --backup-stamp "$DIR/sh/root/var/lib/deltos/last-backup/stamp.json" --addon-routes "$DIR/addon-routes.json" >"$DIR/deltd.log" 2>&1 & echo $! > "$DIR/deltd.pid"
for _ in $(seq 100); do curl -s -o /dev/null --noproxy '*' --resolve home.deltos.lan:80:$ADDR http://home.deltos.lan/ && break; sleep 0.1; done

# --- a second box on the same network, for Other boxes (docs/fleet.md): its own
# CA, certificates and state, HTTPS on port 8443. It shares this rig's people
# (one identityd), which a real second box would not; pairing never uses them.
"$BIN/deltos-tls-provision" --ca-dir "$DIR/ca2" --tls-dir "$DIR/tls2" --key-group root >/dev/null
mkdir -p "$DIR/deltd2" "$DIR/packs2" "$DIR/b4-2"
# backed up two days ago (docs/box-backup.md §7)
printf '{"at":%s,"backup_id":"deltos-backup-x.age","bytes":1}\n' "$(( $(date +%s) - 2*86400 - 600 ))" > "$DIR/stamp2.json"
"$BIN/deltd" --packs "$DIR/packs2" --catalog-dir "$DIR/b4-2" --state-dir "$DIR/deltd2" --webos-host home.deltos.lan \
  --identity-socket "$DIR/identityd.sock" --listen $ADDR:8080 --tls-listen $ADDR:8443 --tls-cert-dir "$DIR/tls2" --health-db "$DIR/health/health.sqlite" --backup-stamp "$DIR/stamp2.json" \
  >"$DIR/deltd2.log" 2>&1 & echo $! > "$DIR/deltd2.pid"
for _ in $(seq 100); do curl -s -o /dev/null --noproxy '*' --resolve home.deltos.lan:8080:$ADDR http://home.deltos.lan:8080/ && break; sleep 0.1; done

# --- people: a teacher, two students with sign-in cards, a guest card ---
python3 -I "$HERE/setup.py" "$DIR" "$ADDR"
echo "rig ready in $DIR"
