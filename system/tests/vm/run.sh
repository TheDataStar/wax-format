#!/bin/sh
# Boot an emulated ARM64 machine (the minimum spec: aarch64, 2 GB RAM) with
# two virtual Wi-Fi radios, install the box on it, reboot, and check from a
# virtual phone that everything came up on its own. No real Pi, no real
# radio (Commander's hold on hardware testing, 2026-11-20).
#
#   system/tests/vm/run.sh --image IMG --debs DIR --bin-dir DIR --pack FILE --more-packs DIR [--media-hub FILE] [--wiki FILE] [--books FILE] [--files FILE] [--messages FILE] [--mail FILE] [--work DIR]
#
# IMG      Ubuntu 24.04 arm64 cloud image (ubuntu-24.04-server-cloudimg-arm64.img)
# --debs   arm64 .debs the image lacks: linux-modules-extra-<its kernel>
#          (mac80211_hwsim), hostapd, dnsmasq-base, iw, wpasupplicant,
#          libpcsclite1, wireless-regdb, and podman with what it needs
#          (system/tests/vm/deb-closure.py lists them)
# --bin-dir  aarch64 builds of deltd, deltos-capability, deltos-net-render, deltos-net-provision,
#          deltos-identityd, deltos-identity-provision, deltos-tls-provision,
#          deltos-backup, deltos-shelld, deltos-pack-check, deltos-healthd and the examples
#          configure_ap_standin, vm_test_pack and vm_test_addon
# --pack   any .wax pack holding a page that matches "evaporation"
# --more-packs  a folder with moby.wax (an English book with "Ishmael") and
#          kusamakura.wax (a Japanese book titled 草枕), both made from real
#          sources by wss (docs/e2e-check-2026-11-29.md says how)
# --media-hub  optional: an unsigned arm64 Video and music bundle
#          (system/addons/media-hub/build.sh arm64 DIR); the guest signs it
#          with its throwaway add-on key, installs it, opens it as a student
#          and as the admin, gives it a folder from the USB stick holding
#          lesson.webm (when one is beside the bundle), and measures it
#          (docs/media-hub.md)
# --wiki   optional: an unsigned arm64 Wiki bundle
#          (system/addons/wiki/build.sh arm64 DIR), installed and checked
#          the same way (docs/wiki.md)
# --books  optional: an unsigned arm64 Books bundle
#          (system/addons/books/build.sh arm64 DIR), with a folder
#          library/ beside it (an EPUB and an audiobook) the guest puts on
#          the USB stick and gives it as books (docs/books.md)
# --files  optional: an unsigned arm64 Files bundle
#          (system/addons/files/build.sh arm64 DIR), installed and checked
#          the same way (docs/files.md)
# --messages optional: an unsigned arm64 Messages bundle
#          (system/addons/messages/build.sh arm64 DIR), installed and checked
#          the same way (docs/messages.md)
# --mail   optional: an unsigned arm64 Email bundle
#          (system/addons/mail/build.sh arm64 DIR), installed and checked
#          the same way (docs/mail.md)
#
# Needs qemu-system-aarch64, AAVMF/QEMU_EFI firmware, qemu-img,
# cloud-localds and mkfs.ext4/debugfs. Without KVM it runs under TCG
# emulation: expect 15 to 40 minutes. Exits 0 only on "RESULT PASS".
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
SYSTEM=$(cd "$HERE/../.." && pwd)
IMG=""; DEBS=""; BIN=""; PACK=""; MORE=""; WORK=""; MEDIA=""; WIKI=""; BOOKS=""; FILES=""; MESSAGES=""; MAIL=""
while [ $# -gt 0 ]; do
    case "$1" in
    --image) IMG=$2; shift 2 ;;
    --debs) DEBS=$2; shift 2 ;;
    --bin-dir) BIN=$2; shift 2 ;;
    --pack) PACK=$2; shift 2 ;;
    --more-packs) MORE=$2; shift 2 ;;
    --media-hub) MEDIA=$2; shift 2 ;;
    --wiki) WIKI=$2; shift 2 ;;
    --books) BOOKS=$2; shift 2 ;;
    --files) FILES=$2; shift 2 ;;
    --messages) MESSAGES=$2; shift 2 ;;
    --mail) MAIL=$2; shift 2 ;;
    --work) WORK=$2; shift 2 ;;
    *) echo "run.sh: unknown argument $1" >&2; exit 2 ;;
    esac
done
[ -n "$IMG" ] && [ -n "$DEBS" ] && [ -n "$BIN" ] && [ -n "$PACK" ] && [ -n "$MORE" ] || { sed -n '2,27p' "$0"; exit 2; }
WORK=${WORK:-$(mktemp -d)}
mkdir -p "$WORK"
echo "work dir: $WORK"

# the shared disk: everything the guest needs, and where results come back
SH=$WORK/share
rm -rf "$SH"; mkdir -p "$SH/bin" "$SH/debs" "$SH/results" "$SH/system"
cp -a "$SYSTEM/." "$SH/system/"
for b in deltd deltos-capability deltos-net-render deltos-net-provision deltos-identityd deltos-identity-provision deltos-tls-provision deltos-backup deltos-shelld deltos-pack-check deltos-healthd; do cp "$BIN/$b" "$SH/bin/"; done
cp "$BIN/deltos-make-update" "$SH/bin/"
cp "$BIN/examples/configure_ap_standin" "$SH/bin/" 2>/dev/null || cp "$BIN/configure_ap_standin" "$SH/bin/"
# the throwaway signed test packs (deltos-shelld example; docs/shelld.md §7)
cp "$BIN/examples/vm_test_pack" "$SH/bin/" 2>/dev/null || cp "$BIN/vm_test_pack" "$SH/bin/"
cp "$BIN/examples/vm_test_addon" "$SH/bin/" 2>/dev/null || cp "$BIN/vm_test_addon" "$SH/bin/"
# optional: identityd's sign-in burst measurement (deltos-identity example)
cp "$BIN/examples/signin_burst" "$SH/bin/" 2>/dev/null || true
# The virtual radio's kernel modules come from linux-modules-extra. Only the
# Wi-Fi ones are copied in: installing the whole package rebuilds the boot
# image, which takes most of an hour under emulation.
for d in "$DEBS"/*.deb; do
    case "$(basename "$d")" in
    linux-modules-extra-*)
        x=$WORK/mx; rm -rf "$x"; mkdir -p "$x"; dpkg-deb -x "$d" "$x"
        for k in "$x"/lib/modules/*; do
            v=$(basename "$k")
            for sub in net/mac80211 net/wireless drivers/net/wireless/virtual; do
                mkdir -p "$SH/modules/$v/kernel/$sub"
                cp -a "$k/kernel/$sub/." "$SH/modules/$v/kernel/$sub/"
            done
        done ;;
    *) cp "$d" "$SH/debs/" ;;
    esac
done
cp "$PACK" "$SH/science.wax"
mkdir -p "$SH/packs"; cp "$MORE/moby.wax" "$MORE/kusamakura.wax" "$SH/packs/"
# the Video and music bundle, on a drive of its own in the guest
# (and lesson.webm beside it, if there is one: a short video the guest puts
# on the USB stick and gives the add-on as a library folder)
if [ -n "$MEDIA" ]; then
    mkdir -p "$SH/media-hub"; cp "$MEDIA" "$SH/media-hub/"
    [ -f "$(dirname "$MEDIA")/lesson.webm" ] && cp "$(dirname "$MEDIA")/lesson.webm" "$SH/media-hub/"
fi
# a blank USB stick (the guest formats it FAT, as a teacher's would come)
rm -f "$WORK/usb.img"; truncate -s 128M "$WORK/usb.img"
rm -f "$WORK/share.img"
# 1 GB, and room for the Video and music bundle when it comes along
SHARE_MB=1024
[ -n "$WIKI" ] && { mkdir -p "$SH/wiki"; cp "$WIKI" "$SH/wiki/"; }
[ -n "$FILES" ] && { mkdir -p "$SH/files"; cp "$FILES" "$SH/files/"; }
[ -n "$MESSAGES" ] && { mkdir -p "$SH/messages"; cp "$MESSAGES" "$SH/messages/"; }
[ -n "$MAIL" ] && { mkdir -p "$SH/mail"; cp "$MAIL" "$SH/mail/"; }
if [ -n "$BOOKS" ]; then
    mkdir -p "$SH/books"; cp "$BOOKS" "$SH/books/"
    [ -d "$(dirname "$BOOKS")/library" ] && cp -r "$(dirname "$BOOKS")/library" "$SH/books/"
fi
[ -d "$SH/media-hub" ] && SHARE_MB=$(( SHARE_MB + $(du -sm "$SH/media-hub" | cut -f1) ))
mkfs.ext4 -q -L DELTSHARE -d "$SH" "$WORK/share.img" ${SHARE_MB}M

cat > "$WORK/user-data" <<'UD'
#cloud-config
mounts:
  - [ "LABEL=DELTSHARE", /mnt/share, ext4, "defaults,nofail", "0", "2" ]
runcmd:
  - [ sh, -c, "mkdir -p /mnt/share && (mountpoint -q /mnt/share || mount LABEL=DELTSHARE /mnt/share) && /mnt/share/system/tests/vm/guest-setup.sh" ]
UD
printf 'instance-id: deltos-vm-test\nlocal-hostname: deltos-box\n' > "$WORK/meta-data"
cloud-localds "$WORK/seed.img" "$WORK/user-data" "$WORK/meta-data"

# 32 GB: the minimum spec's drive (contract §2.1), which the capability
# record measures and the classroom profile requires (docs/box-capability.md).
# Sparse, so it costs only what the guest writes.
qemu-img create -q -f qcow2 -F qcow2 -b "$(realpath "$IMG")" "$WORK/disk.qcow2" 32G
FW=/usr/share/AAVMF/AAVMF_CODE.fd
[ -e "$FW" ] || FW=/usr/share/qemu-efi-aarch64/QEMU_EFI.fd
cp /usr/share/AAVMF/AAVMF_VARS.fd "$WORK/vars.fd" 2>/dev/null || truncate -s 64M "$WORK/vars.fd"
ACCEL="-accel tcg,thread=multi -cpu max"
[ -w /dev/kvm ] && [ "$(uname -m)" = aarch64 ] && ACCEL="-accel kvm -cpu host"

# Runs both boots; the guest powers itself off after the checks.
timeout 180m qemu-system-aarch64 -M virt $ACCEL -smp 4 -m 2048 \
    -drive if=pflash,format=raw,readonly=on,file="$FW" \
    -drive if=pflash,format=raw,file="$WORK/vars.fd" \
    -drive if=virtio,format=qcow2,file="$WORK/disk.qcow2" \
    -drive if=virtio,format=raw,file="$WORK/seed.img" \
    -drive if=virtio,format=raw,file="$WORK/share.img" \
    -device qemu-xhci -drive if=none,id=stick,format=raw,file="$WORK/usb.img" -device usb-storage,drive=stick,removable=on \
    -nic user,model=virtio-net-pci \
    -display none -serial file:"$WORK/console.log" 2>"$WORK/qemu.log" \
    || { echo "qemu ended abnormally (see $WORK/qemu.log, $WORK/console.log)"; }

for f in setup.txt setup.log test.txt journal.txt measure-os.txt measure.txt; do
    debugfs -R "dump /results/$f $WORK/$f" "$WORK/share.img" >/dev/null 2>&1 || true
done
echo "--- first boot (install, unprovisioned check, provision) ---"
cat "$WORK/setup.txt" 2>/dev/null || echo "no setup results; see $WORK/setup.log and $WORK/console.log"
echo "--- memory: the operating system alone (first boot, nothing provisioned) ---"
cat "$WORK/measure-os.txt" 2>/dev/null || echo "none"
echo "--- memory: the running box (second boot) ---"
cat "$WORK/measure.txt" 2>/dev/null || echo "none"
echo "--- second boot (the box came up on its own) ---"
cat "$WORK/test.txt" 2>/dev/null || echo "no test results; see $WORK/console.log"
grep -q '^unprovisioned_failed_units=0$' "$WORK/setup.txt" 2>/dev/null || { echo "FAIL: an unprovisioned box had failed units"; exit 1; }
grep -q '^unprovisioned_active=0$' "$WORK/setup.txt" 2>/dev/null || { echo "FAIL: an unprovisioned box started services"; exit 1; }
grep -q '^capability_floor_refused=yes$' "$WORK/setup.txt" 2>/dev/null || { echo "FAIL: a profile above this box's floor was accepted"; exit 1; }
grep -q '^capability_reprovision_refused=yes$' "$WORK/setup.txt" 2>/dev/null || { echo "FAIL: the profile was chosen twice"; exit 1; }
grep -q '^reprovision_refused=yes$' "$WORK/setup.txt" 2>/dev/null || { echo "FAIL: provisioning ran twice"; exit 1; }
grep -q '^admin_reprovision_refused=yes$' "$WORK/setup.txt" 2>/dev/null || { echo "FAIL: a second first admin was made"; exit 1; }
grep -q '^RESULT PASS$' "$WORK/test.txt" 2>/dev/null
