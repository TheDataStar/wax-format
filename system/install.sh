#!/bin/sh
# Install the DeltOS box services (docs/box-radio-and-boot.md §5).
#
#   system/install.sh --bin-dir DIR [--destdir DIR] [--no-enable] [--version X.Y.Z]
#
# --bin-dir   where the built deltd, deltos-capability, deltos-net-render, deltos-net-provision,
#             deltos-identityd, deltos-identity-provision and
#             deltos-tls-provision, deltos-backup, deltos-shelld, deltos-pack-check and deltos-healthd are
#             (e.g. target/release)
# --destdir   install into an image tree instead of this machine (the
#             appliance image build); nothing is enabled or started there
#             beyond the target link
# --no-enable install only; do not enable the boot target
# --version   the release these programs are (default: deltos-shelld's crate
#             version); they go in /usr/lib/deltos/releases/<version>/bin and
#             /usr/lib/deltos/bin links there, so a system update can be
#             applied beside them and rolled back (docs/shelld.md §3.5)
#
# It does not start anything and does not write network settings: a new box
# gets those once, from deltos-net-provision, and the services start at the
# next boot (or with: systemctl start deltos-box.target).
set -eu

HERE=$(cd "$(dirname "$0")" && pwd)
BIN=""; DEST=""; ENABLE=1; VERSION=""
while [ $# -gt 0 ]; do
    case "$1" in
    --bin-dir) BIN=$2; shift 2 ;;
    --destdir) DEST=$2; shift 2 ;;
    --no-enable) ENABLE=0; shift ;;
    --version) VERSION=$2; shift 2 ;;
    *) echo "install.sh: unknown argument $1" >&2; exit 2 ;;
    esac
done
die() { echo "install.sh: $*" >&2; exit 1; }
[ -n "$BIN" ] || die "--bin-dir is required"
[ -n "$VERSION" ] || [ -f "$HERE/../crates/deltos-shelld/Cargo.toml" ] || die "--version is required outside the repository"
[ -n "$VERSION" ] || VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$HERE/../crates/deltos-shelld/Cargo.toml" | head -n 1)
echo "$VERSION" | grep -Eq '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$' || die "--version $VERSION is not MAJOR.MINOR.PATCH"
BINS="deltd deltos-capability deltos-net-render deltos-net-provision deltos-identityd deltos-identity-provision deltos-tls-provision deltos-backup deltos-shelld deltos-pack-check deltos-healthd"
for b in $BINS; do
    [ -x "$BIN/$b" ] || die "$BIN/$b is missing; build with: cargo build --release -p deltlib -p deltos-net -p deltos-identity -p deltos-tls -p deltos-backup -p deltos-shelld -p deltos-health"
done

if [ -z "$DEST" ]; then
    [ "$(id -u)" = 0 ] || die "run as root"
    [ -d /run/systemd/system ] || die "this machine does not run systemd"
    for t in hostapd dnsmasq nft ip sha256sum; do
        command -v "$t" >/dev/null 2>&1 || [ -x "/usr/sbin/$t" ] || die "$t is missing (Debian/Ubuntu: apt install hostapd dnsmasq-base nftables iproute2)"
    done
    # Joining another Wi-Fi network for the box's internet (optional, needs a
    # second radio): wpa_supplicant and a udhcpc. Missing, only that is refused.
    command -v wpa_supplicant >/dev/null 2>&1 || [ -x /usr/sbin/wpa_supplicant ] \
        || echo "install.sh: note: wpa_supplicant is missing; the box cannot join another Wi-Fi network (apt install wpasupplicant)" >&2
    command -v udhcpc >/dev/null 2>&1 || command -v busybox >/dev/null 2>&1 \
        || echo "install.sh: note: no udhcpc; the box cannot join another Wi-Fi network (apt install udhcpc)" >&2
    # Two DNS or DHCP servers on one machine fight over the same ports.
    # The person's own services are theirs: say so and stop, never disable them.
    for s in dnsmasq.service hostapd.service; do
        if systemctl is-active --quiet "$s"; then
            die "$s is already running here. DeltOS runs its own copy (deltos-${s}); stop and disable $s first if this machine is to be a DeltOS box"
        fi
    done
fi

U=$DEST/usr/lib
R=$U/deltos/releases/$VERSION
install -d "$R/bin" "$U/deltos/libexec" "$U/systemd/system" "$U/sysusers.d" "$U/tmpfiles.d"
for b in $BINS; do
    install -m 0755 "$BIN/$b" "$R/bin/$b"
done
# bin is a link to the release that runs; one installed before releases
# were folders is replaced by the link
if [ -d "$U/deltos/bin" ] && [ ! -L "$U/deltos/bin" ]; then rm -rf "$U/deltos/bin"; fi
ln -sfn "releases/$VERSION/bin" "$U/deltos/bin.new" && mv -T "$U/deltos/bin.new" "$U/deltos/bin"
for f in "$HERE"/libexec/*; do install -m 0755 "$f" "$U/deltos/libexec/"; done
# The base services' manifests: the fit check counts them (docs/base-addons-admin.md §6)
install -d "$U/deltos/apps"
for f in "$HERE"/apps/*.toml; do install -m 0644 "$f" "$U/deltos/apps/"; done
for f in "$HERE"/systemd/*; do install -m 0644 "$f" "$U/systemd/system/"; done
install -m 0644 "$HERE/sysusers.d/deltos.conf" "$U/sysusers.d/deltos.conf"
install -m 0644 "$HERE/tmpfiles.d/deltos.conf" "$U/tmpfiles.d/deltos.conf"
# Add-ons run under Podman with --userns=auto (docs/addon-platform.md §3):
# it takes each container's user range from the "containers" entries, far
# above any person's or service's id. /etc/deltos holds the add-on firewall.
install -d -m 0755 "$DEST/etc/deltos"
for f in subuid subgid; do
    touch "$DEST/etc/$f"
    grep -q '^containers:' "$DEST/etc/$f" || echo "containers:2147483647:2147483648" >> "$DEST/etc/$f"
done
# Podman's own API socket, its registry auto-update and its restart-policy
# service come enabled with the package; a box uses none of them (systemd
# runs each add-on, images come only in signed bundles), so they are masked:
# no root API door, nothing pulled from the internet.
install -d "$DEST/etc/systemd/system"
# Ubuntu 24.04 gives podman and crun AppArmor profiles of their own
# ("podman" and "crun", which only name them), and Podman's container
# profile accepts signals only from unconfined processes, so no container
# could be stopped or healed (https://bugs.launchpad.net/bugs/2040483,
# unfixed in 24.04's packages). Both run unconfined, as on every other
# distribution; the containers keep Podman's own profile
# (docs/addon-platform.md §14).
AA_UNNAMED="podman crun"
for p in $AA_UNNAMED; do
    if [ -e "$DEST/etc/apparmor.d/$p" ]; then
        install -d "$DEST/etc/apparmor.d/disable"
        ln -sfn "/etc/apparmor.d/$p" "$DEST/etc/apparmor.d/disable/$p"
    fi
done
PODMAN_UNITS="podman.socket podman.service podman-auto-update.timer podman-auto-update.service podman-restart.service"
for u in $PODMAN_UNITS; do ln -sfn /dev/null "$DEST/etc/systemd/system/$u"; done

if [ -n "$DEST" ]; then
    if [ "$ENABLE" = 1 ]; then
        install -d "$DEST/etc/systemd/system/multi-user.target.wants"
        ln -sf /usr/lib/systemd/system/deltos-box.target "$DEST/etc/systemd/system/multi-user.target.wants/deltos-box.target"
    fi
    echo "installed into $DEST"
    exit 0
fi

systemd-sysusers deltos.conf
systemd-tmpfiles --create deltos.conf
systemctl daemon-reload
systemctl stop $PODMAN_UNITS 2>/dev/null || true
for p in $AA_UNNAMED; do
    if [ -e "/etc/apparmor.d/$p" ] && command -v apparmor_parser >/dev/null; then
        apparmor_parser -R "/etc/apparmor.d/$p" 2>/dev/null || true
    fi
done
if [ "$ENABLE" = 1 ]; then
    systemctl enable deltos-box.target
fi
cat <<MSG
DeltOS box services installed.
Next, once per box:
  0. what it runs:      /usr/lib/deltos/bin/deltos-capability provision --profile <kiosk|classroom|community_hub|field_ops>
                        (measures the box and refuses a profile it is below; docs/box-capability.md)
  1. network settings:  /usr/lib/deltos/bin/deltos-net-provision /var/lib/deltos/network/registry.sqlite <settings-file>
  2. the first admin:   runuser -u deltos-identity -- /usr/lib/deltos/bin/deltos-identity-provision \
                          --display-name 'Your name' --sign-in-name admin
                        (prints the generated password once; only its hash is kept)
  3. start:             systemctl start deltos-box.target   (or reboot)
The box makes its own certificates at start (deltos-tls.service) and prints
their fingerprint: journalctl -u deltos-tls. Teachers and admins install
http://home.deltos.lan/api/v1/certificate/ca.crt on their devices once,
after comparing that fingerprint (docs/box-certificates.md §5).
MSG
