#!/bin/bash
# Second boot of the test machine: the box came up on its own. Join it from
# a virtual phone and check what a phone and an attacker would see.
# Writes TAP-style lines to results/test.txt and a final RESULT line.
set -u
S=/mnt/share
OUT=$S/results/test.txt
: > "$OUT"
FAILS=0
ok()   { echo "ok - $*" | tee -a "$OUT" > /dev/console; }
bad()  { echo "not ok - $*" | tee -a "$OUT" > /dev/console; FAILS=$((FAILS+1)); }
check() { local what=$1; shift; if "$@" >/dev/null 2>&1; then ok "$what"; else bad "$what"; fi; }
info() { echo "# $*" | tee -a "$OUT" > /dev/console; }
until_t() { local t=$1; shift; local i=0; while ! "$@" >/dev/null 2>&1; do i=$((i+1)); [ $i -ge "$t" ] && return 1; sleep 1; done; }
P="ip netns exec phone"
pid() { systemctl show -p MainPID --value "$1"; }

info "kernel $(uname -r) $(uname -m), RAM $(awk '/MemTotal/{print $2}' /proc/meminfo) kB"

# --- the box started itself -------------------------------------------------
for u in deltos-net-render deltos-hotspot-address deltos-uplink-firewall deltos-hostapd deltos-dnsmasq deltos-identityd deltos-deltd; do
  if until_t 120 systemctl is-active --quiet "$u.service"; then ok "$u started at boot"; else bad "$u started at boot ($(systemctl is-active $u.service))"; journalctl -b -u $u --no-pager | tail -20 >> "$OUT"; fi
done
check "deltos-net-changed.path watching" systemctl is-active --quiet deltos-net-changed.path
check "deltos-tls ran at boot and succeeded" bash -c "[ \"\$(systemctl show -p Result --value deltos-tls.service)\" = success ] && [ \"\$(systemctl show -p ExecMainStatus --value deltos-tls.service)\" = 0 ] && [ \"\$(systemctl show -p ExecMainExitTimestampMonotonic --value deltos-tls.service)\" != 0 ]"
check "the certificates were made before deltd started" bash -c "[ \$(systemctl show -p ExecMainExitTimestampMonotonic --value deltos-tls) -lt \$(systemctl show -p ActiveEnterTimestampMonotonic --value deltos-deltd) ]"
check "the daily certificate check is scheduled" systemctl is-active --quiet deltos-tls.timer
# --- the box measured itself (docs/box-capability.md) ----------------------
CAPREC=/var/lib/deltos/capability.json
info "capability record: $(tr -d ' \n' < $CAPREC)"
cf() { python3 -c "import json,sys; print(json.load(open('$CAPREC'))[sys.argv[1]])" "$1"; }
check "the box measured itself at boot, before every DeltOS service" bash -c "[ \"\$(systemctl show -p Result --value deltos-capability)\" = success ] && for u in deltos-hostapd deltos-dnsmasq deltos-identityd deltos-shelld deltos-deltd; do [ \$(systemctl show -p ExecMainExitTimestampMonotonic --value deltos-capability) -lt \$(systemctl show -p ActiveEnterTimestampMonotonic --value \$u) ] || exit 1; done"
check "the record keeps the profile chosen at setup (classroom), schema 1, readable by all (0644 root)" bash -c "[ \"$(cf profile)\" = classroom ] && [ \"$(cf schema)\" = 1 ] && [ \"\$(stat -c '%a %U' $CAPREC)\" = '644 root' ]"
check "memory: installed size from MemTotal, rounded up to a whole GiB" test "$(cf ram_bytes)" = "$(awk '/MemTotal/{t=$2*1024; g=1073741824; print int((t+g-1)/g)*g}' /proc/meminfo)"
check "storage: the whole drive the state tree is on" test "$(cf storage_bytes)" = "$(( $(cat /sys/block/$(lsblk -no pkname "$(findmnt -no source -T /var/lib/deltos)")/size) * 512 ))"
check "architecture aarch64, no graphics device, a radio that can be a hotspot" bash -c "[ \"$(cf arch)\" = aarch64 ] && [ \"$(cf gpu)\" = none ] && [ \"$(cf has_wifi)\" = True ] && [ \"$(cf can_ap)\" = True ]"
check "the clock matches the machine (has_rtc)" bash -c "if ls /sys/class/rtc/rtc* >/dev/null 2>&1; then [ \"$(cf has_rtc)\" = True ]; else [ \"$(cf has_rtc)\" = False ]; fi"
check "os_ram_bytes measured with no DeltOS service running (more than 0, under the whole)" bash -c "o=$(cf os_ram_bytes); [ \"\$o\" -gt 0 ] && [ \"\$o\" -lt $(cf ram_bytes) ]"
info "os_ram_bytes at boot: $(( $(cf os_ram_bytes) / 1048576 )) MiB (installed $(( $(cf ram_bytes) / 1048576 )) MiB less MemAvailable before any DeltOS service)"
o_before=$(cf os_ram_bytes)
/usr/lib/deltos/bin/deltos-capability measure > /dev/null 2> /tmp/cap-measure.err
check "measured again with the services running, it keeps os_ram_bytes and says why" bash -c "[ \"$(cf os_ram_bytes)\" = $o_before ] && grep -q 'kept from the last measurement' /tmp/cap-measure.err"

check "no DeltOS unit failed" test "$(systemctl list-units --failed --plain --no-legend 'deltos-*' | wc -l)" = 0
for u in deltos-net-render deltos-hostapd deltos-dnsmasq deltos-identityd deltos-deltd; do
  info "$u became active $(systemctl show -p ActiveEnterTimestampMonotonic --value $u.service | awk '{printf "%.1f", $1/1e6}') s after boot"
done

# --- memory, idle, before any test touches the box --------------------------
M=$S/results/measure.txt
rss() { awk -v k="$2" '$1==k":"{print $2}' "/proc/$(pid "$1")/status"; }
{
  echo "idle_mem_used_kib=$(awk '/MemTotal/{t=$2} /MemAvailable/{a=$2} END{print t-a}' /proc/meminfo)"
  for u in deltos-hostapd deltos-dnsmasq deltos-identityd deltos-shelld deltos-deltd; do echo "idle_${u}_rss_kib=$(rss $u VmRSS)"; done
} > "$M"

# --- privilege separation ----------------------------------------------------
check "deltd runs as deltos-deltd" test "$(ps -o user= -p "$(pid deltos-deltd)")" = deltos-deltd
check "dnsmasq runs as deltos-dns" test "$(ps -o user= -p "$(pid deltos-dnsmasq)")" = deltos-dns
check "deltd holds only CAP_NET_BIND_SERVICE" grep -q '^CapEff:[[:space:]]*0000000000000400$' "/proc/$(pid deltos-deltd)/status"
check "dnsmasq holds only bind, raw and net-admin" grep -q '^CapEff:[[:space:]]*0000000000003400$' "/proc/$(pid deltos-dnsmasq)/status"
check "hostapd holds only net-admin and raw" grep -q '^CapEff:[[:space:]]*0000000000003000$' "/proc/$(pid deltos-hostapd)/status"
check "deltos-deltd is in deltos-shellc" bash -c 'id -nG deltos-deltd | grep -qw deltos-shellc'
check "hostapd.conf (Wi-Fi password) is root-only 0600" test "$(stat -c '%a %U' /run/deltos/network/hostapd.conf)" = "600 root"
check "the registry's directory is root-only 0700" test "$(stat -c '%a %U' /var/lib/deltos/network)" = "700 root"
check "deltd cannot see the registry or settings" bash -c "! nsenter -t $(pid deltos-deltd) -m test -e /var/lib/deltos/network/registry.sqlite && ! nsenter -t $(pid deltos-deltd) -m test -e /run/deltos/network/hostapd.conf"
check "dnsmasq cannot see the registry" bash -c "! nsenter -t $(pid deltos-dnsmasq) -m test -e /var/lib/deltos/network/registry.sqlite"
check "deltd cannot write the packs" bash -c "! nsenter -t $(pid deltos-deltd) -m -S 0 touch /var/lib/deltos/packs/x"
check "identityd runs as deltos-identity" test "$(ps -o user= -p "$(pid deltos-identityd)")" = deltos-identity
check "identityd holds no powers at all" grep -q '^CapEff:[[:space:]]*0000000000000000$' "/proc/$(pid deltos-identityd)/status"
check "identityd has no network, only loopback" bash -c "[ \"\$(nsenter -t $(pid deltos-identityd) -n ip -o link | wc -l)\" = 1 ]"
check "identityd started before deltd" bash -c "[ \$(systemctl show -p ActiveEnterTimestampMonotonic --value deltos-identityd) -lt \$(systemctl show -p ActiveEnterTimestampMonotonic --value deltos-deltd) ]"
check "the register is its owner's alone (0700, files 0600)" bash -c "[ \"\$(stat -c '%a %U' /var/lib/deltos/identity)\" = '700 deltos-identity' ] && [ \"\$(stat -c %a /var/lib/deltos/identity/identity.sqlite)\" = 600 ] && [ \"\$(stat -c %a /var/lib/deltos/identity/card-key)\" = 600 ]"
check "identityd's socket is 0660 deltos-identity:deltos-identc" test "$(stat -c '%a %U %G' /run/deltos/identity/identityd.sock)" = "660 deltos-identity deltos-identc"
check "deltos-deltd is in deltos-identc" bash -c 'id -nG deltos-deltd | grep -qw deltos-identc'
check "deltd cannot see the register" bash -c "! nsenter -t $(pid deltos-deltd) -m test -e /var/lib/deltos/identity/identity.sqlite"
check "another user cannot reach identityd's socket" bash -c "! runuser -u nobody -- python3 -c \"import socket;s=socket.socket(socket.AF_UNIX);s.connect('/run/deltos/identity/identityd.sock')\""
check "the TLS keys are readable by deltd only" bash -c "[ \"\$(stat -c '%a %U %G' /var/lib/deltos/tls/deltos.lan.key)\" = '640 root deltos-deltd' ] && [ \"\$(stat -c '%a %U %G' /var/lib/deltos/tls/deltos-packs.lan.key)\" = '640 root deltos-deltd' ]"
check "the CA key is root's alone (directory 0700, key 0600)" bash -c "[ \"\$(stat -c '%a %U' /var/lib/deltos/ca)\" = '700 root' ] && [ \"\$(stat -c '%a %U' /var/lib/deltos/ca/ca.key)\" = '600 root' ]"
check "deltd cannot see the CA key" bash -c "! nsenter -t $(pid deltos-deltd) -m test -e /var/lib/deltos/ca/ca.key && ! test -e /var/lib/deltos/tls/ca.key"
FP_BOX=$(journalctl -b -u deltos-tls --no-pager -o cat | sed -n 's/^ *\([0-9A-F:]\{95\}\) *$/\1/p' | tail -1)
info "box CA fingerprint printed at boot: $FP_BOX"
# Name constraint: even with the CA key, a certificate for another site fails
T=$(mktemp -d)
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj /CN=bank.example.com -keyout $T/k -out $T/csr 2>/dev/null
printf 'subjectAltName=DNS:bank.example.com\n' > $T/ext
openssl x509 -req -in $T/csr -CA /var/lib/deltos/ca/ca.crt -CAkey /var/lib/deltos/ca/ca.key -CAserial $T/srl -CAcreateserial -days 5 -extfile $T/ext -out $T/evil.crt 2>/dev/null
check "the box CA cannot vouch for another website (name constraint)" bash -c "[ -s $T/evil.crt ] && ! openssl verify -CAfile /var/lib/deltos/ca/ca.crt $T/evil.crt && openssl verify -CAfile /var/lib/deltos/ca/ca.crt /var/lib/deltos/tls/deltos.lan.crt"
rm -rf $T
# deltos-shelld, the key holder (docs/shelld.md)
check "shelld runs as root" test "$(ps -o user= -p "$(pid deltos-shelld)")" = root
check "shelld has no network, only loopback (rule 1)" bash -c "[ \"\$(nsenter -t $(pid deltos-shelld) -n ip -o link | wc -l)\" = 1 ]"
check "shelld's socket is 0660 root:deltos-shellc" test "$(stat -c '%a %U %G' /run/deltos/shelld/shelld.sock)" = "660 root deltos-shellc"
check "shelld opens no TCP or UDP port" bash -c "! ss -Htulpn | grep -q deltos-shelld"
check "shelld started after identityd and before deltd" bash -c "[ \$(systemctl show -p ActiveEnterTimestampMonotonic --value deltos-identityd) -lt \$(systemctl show -p ActiveEnterTimestampMonotonic --value deltos-shelld) ] && [ \$(systemctl show -p ActiveEnterTimestampMonotonic --value deltos-shelld) -lt \$(systemctl show -p ActiveEnterTimestampMonotonic --value deltos-deltd) ]"
SC=/mnt/share/system/tests/vm/shelld-call.py
check "deltd's user reaches shelld" bash -c "runuser -u deltos-deltd -- python3 $SC '{\"call\":\"list\",\"listing\":\"actions\"}' | grep -q install_addon"
check "another user cannot open shelld's socket" bash -c "! runuser -u nobody -- python3 $SC '{\"call\":\"list\",\"listing\":\"actions\"}'"
check "a user in the socket's group but not deltd is disconnected unanswered" bash -c "runuser -u deltos-identity -g deltos-shellc -- python3 $SC '{\"call\":\"list\",\"listing\":\"actions\"}'; [ \$? = 3 ]"
check "hostapd has no control socket" bash -c '! ls /var/run/hostapd 2>/dev/null | grep -q .'

# --- a phone joins ----------------------------------------------------------
ip netns add phone
iw phy phy1 set netns name phone
$P ip link set lo up
$P ip link set wlan1 up
mkdir -p /etc/netns/phone
echo "nameserver 10.42.0.1" > /etc/netns/phone/resolv.conf
cat > /tmp/phone.conf <<'W'
ctrl_interface=/run/wpa-phone
network={
  ssid="DeltOS VM Test"
  psk="test-only passphrase"
  key_mgmt=WPA-PSK
}
W
cat > /tmp/phone-wrong.conf <<'W'
ctrl_interface=/run/wpa-phone
network={
  ssid="DeltOS VM Test"
  psk="not the passphrase"
  key_mgmt=WPA-PSK
}
W
# joined = the key handshake finished (associating alone happens even with a wrong password)
joined() { $P wpa_cli -p /run/wpa-phone -i wlan1 status 2>/dev/null | grep -q '^wpa_state=COMPLETED$'; }

$P wpa_supplicant -B -i wlan1 -c /tmp/phone-wrong.conf -P /run/wpa-phone.pid >/dev/null
if until_t 25 joined; then bad "a wrong Wi-Fi password is refused"; else ok "a wrong Wi-Fi password is refused"; fi
check "the box saw the wrong password" bash -c "journalctl -b -u deltos-hostapd --no-pager | grep -q AP-STA-POSSIBLE-PSK-MISMATCH"
kill "$(cat /run/wpa-phone.pid)"; sleep 1

$P wpa_supplicant -B -i wlan1 -c /tmp/phone.conf -P /run/wpa-phone.pid >/dev/null
if until_t 60 joined; then ok "phone joins the hotspot with the right password"; else bad "phone joins the hotspot"; fi
info "$($P iw dev wlan1 link | grep -E 'SSID|freq' | tr '\n' ' ')"

cat > /tmp/udhcpc.sh <<'U'
#!/bin/sh
[ "$1" = bound ] || exit 0
ip addr add "$ip/$mask" dev "$interface"
ip route add default via "$router"
echo "$ip $dns $router" > /tmp/lease.txt
U
chmod +x /tmp/udhcpc.sh
rm -f /tmp/lease.txt
$P busybox udhcpc -i wlan1 -n -q -f -t 10 -T 2 -s /tmp/udhcpc.sh >/dev/null 2>&1
read -r PIP PDNS PGW < /tmp/lease.txt 2>/dev/null || true
info "phone got ${PIP:-nothing}, DNS ${PDNS:-?}, router ${PGW:-?}"
check "phone gets an address on 10.42.0.0/24" bash -c "[[ '${PIP:-}' == 10.42.0.* && '${PIP:-}' != 10.42.0.1 ]]"
check "DHCP names the box as DNS server" test "${PDNS:-}" = 10.42.0.1
check "the lease is visible to the box" grep -q "${PIP:-none}" /run/deltos/network/leases

dig1() { $P dig +short +time=2 +tries=1 @10.42.0.1 "$1" | head -1; }
check "WebOS name resolves to the box" test "$(dig1 home.deltos.lan)" = 10.42.0.1
check "a fresh pack hostname resolves to the box" test "$(dig1 pack-3-g1-0123456789abcdef.deltos-packs.lan)" = 10.42.0.1
check "an outside name is 'no such name' at once (offline)" bash -c "$P dig +time=2 +tries=1 @10.42.0.1 example.com | grep -q 'status: NXDOMAIN'"
check "Android's internet check resolves to the box" test "$(dig1 connectivitycheck.gstatic.com)" = 10.42.0.1

C="$P curl -s -o /dev/null -w %{http_code} --max-time 5"
# A teacher's device trusts the box once: it fetches the CA over plain
# HTTP and compares its fingerprint with the one the box shows itself.
CA=/tmp/box-ca.pem
check "the phone downloads the box CA over plain HTTP, no session" bash -c "[ \"\$($P curl -s --max-time 10 -o /tmp/box-ca.der -w '%{http_code} %{content_type}' http://home.deltos.lan/api/v1/certificate/ca.crt)\" = '200 application/x-x509-ca-cert' ]"
openssl x509 -inform DER -in /tmp/box-ca.der -out $CA 2>/dev/null
FP_PHONE=$(openssl x509 -inform DER -in /tmp/box-ca.der -noout -fingerprint -sha256 2>/dev/null | sed 's/.*=//')
check "its fingerprint is the one the box printed" bash -c "[ -n '$FP_BOX' ] && [ '$FP_PHONE' = '$FP_BOX' ]"
check "the box API states the same fingerprint" bash -c "$P curl -s --max-time 10 http://home.deltos.lan/api/v1/certificate | grep -q '\"fingerprint_sha256\":\"$FP_BOX\"'"
ADMIN_PW=$(cat /root/admin-pw)
J=/tmp/jars; mkdir -p $J
# a JSON field from a file (python3 is in the image)
jf() { python3 -c "import json,sys; v=json.load(open('$1')); print(v$2)" 2>/dev/null; }
# a write: the WebOS's own origin, and the session's anti-forgery token once signed in
W() { local jar=$1 scheme=$2 method=$3 path=$4 data=${5:-}
      local csrf="" body=()
      [ -f "$jar.csrf" ] && csrf=$(cat "$jar.csrf")
      [ -n "$data" ] && body=(-H 'Content-Type: application/json' -d "$data")
      $P curl -s --max-time 10 --cacert $CA -b "$jar" -c "$jar" -o "$jar.out" -w '%{http_code}' -X "$method" \
        -H "Origin: $scheme://home.deltos.lan" -H "X-Delt-CSRF: $csrf" "${body[@]}" \
        "$scheme://home.deltos.lan/api/v1$path"
      t=$(jf "$jar.out" "['csrf_token']"); [ -n "$t" ] && [ "$t" != None ] && echo "$t" > "$jar.csrf"; }
G() { $P curl -s --max-time 10 --cacert $CA -b "$1" -c "$1" -o "$1.out" -w '%{http_code}' "$2://home.deltos.lan/api/v1$3"; }
# the checks run their commands in a child bash, which needs these too
export P CA J
export -f jf W G

check "box API refuses a phone with no session (401)" test "$($C http://home.deltos.lan/api/v1/status)" = 401
check "an admin password over plain HTTP is refused (403 secure_connection_required)" bash -c "[ \"\$(W $J/plain http POST /session '{\"sign_in_name\":\"admin\",\"password\":\"$ADMIN_PW\"}')\" = 403 ] && grep -q secure_connection_required $J/plain.out"
check "HTTPS answers with the box's deltos.lan certificate" bash -c "$P curl -s --max-time 10 --cacert $CA -o /dev/null https://home.deltos.lan/api/v1/openapi.json"
code=$(W $J/admin https POST /session "{\"sign_in_name\":\"admin\",\"password\":\"$ADMIN_PW\"}")
check "the admin signs in over HTTPS to a secure session" bash -c "[ $code = 200 ] && [ \"\$(jf $J/admin.out \"['secure']\")\" = True ]"
check "the secure cookie is __Host- and Secure" grep -q '__Host-delt_session' $J/admin
check "HTTPS answers carry HSTS for the WebOS name only" bash -c "$P curl -s -D - -o /dev/null --cacert $CA -b $J/admin https://home.deltos.lan/api/v1/session | grep -qi '^strict-transport-security: max-age=31536000'"
code=$(W $J/admin https POST /profiles '{"display_name":"Amara","kind":"passwordless","class_or_group":"5a","roles":[{"role":"student"}]}')
STUDENT=$(jf $J/admin.out "['profile_id']")
check "the admin adds a student (201)" test "$code" = 201
code=$(W $J/admin https POST "/classes/5a/members/$STUDENT/sign-in-card" '')
CARD=$(jf $J/admin.out "['code']")
check "the admin issues the student a sign-in card" bash -c "[ $code = 201 ] && [[ '$CARD' =~ ^[0-9A-Z]{5}-[0-9A-Z]{5}$ ]]"
ADMIN_COOKIE=$(awk '$6=="__Host-delt_session"{print $7}' $J/admin)
check "a card cannot be issued over plain HTTP, even with the admin's cookie replayed (403)" bash -c "[ \"\$($P curl -s -o /dev/null -w %{http_code} --max-time 10 -X POST -H 'Origin: http://home.deltos.lan' -H \"X-Delt-CSRF: \$(cat $J/admin.csrf)\" -H 'Cookie: delt_session=$ADMIN_COOKIE' http://home.deltos.lan/api/v1/classes/5a/members/$STUDENT/sign-in-card)\" = 403 ]"
# deltd's side of the boundary, by hand: the admin's live HTTPS session
# taken to shelld the way deltd will take it. shelld asks identityd itself.
SA() { runuser -u deltos-deltd -- python3 $SC "$1" 2>/dev/null; }
ACT() { SA "{\"call\":\"act\",\"action\":\"$1\",\"args\":$2,\"session\":\"$3\",\"over_https\":$4}"; }
JOB() { local id i=0 j; id=$(echo "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"]["job"])') || return 1
  while [ $i -lt 120 ]; do j=$(SA "{\"call\":\"job\",\"job\":\"$id\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
    echo "$j" | grep -q finished_at && { echo "$j"; return 0; }; i=$((i+1)); sleep 1; done; return 1; }
NAME='{"name":"printer.deltos.lan","target":"10.42.0.20","requested_by":"vm"}'
ZERO=$(printf '0%.0s' $(seq 64))
r=$(ACT approve_name "$NAME" "$ZERO" true); echo "# $r" >> "$OUT"
check "shelld refuses a made-up session (not_signed_in)" bash -c "echo '$r' | grep -q not_signed_in"
r=$(ACT approve_name "$NAME" "$ADMIN_COOKIE" false)
check "shelld refuses the admin's session said to be plain HTTP" bash -c "echo '$r' | grep -q secure_connection_required"
r=$(ACT approve_name "$NAME" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
check "shelld approves a name with the admin's HTTPS session" bash -c "echo '$r' | grep -q '\"ok\"'"
if until_t 20 bash -c "[ \"\$($P dig +short +time=2 +tries=1 @10.42.0.1 printer.deltos.lan | head -1)\" = 10.42.0.20 ]"; then ok "the phone resolves the name shelld approved, with no restart by hand"; else bad "the phone resolves the name shelld approved"; fi
# a drive, as mount_removable will make one (not built yet: docs/shelld.md §6)
mkdir -p /run/deltos/drives/usb1 && mount -t tmpfs -o size=256m tmpfs /run/deltos/drives/usb1
r=$(SA "{\"call\":\"list\",\"listing\":\"drives\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
check "shelld lists the drive by id" bash -c "echo '$r' | grep -q '\"id\":\"usb1\"'"
t0=$(date +%s)
j=$(JOB "$(ACT start_backup '{"drive":"usb1","passphrase":"vm shelld backup passphrase"}' "$ADMIN_COOKIE" true)"); echo "# $j" >> "$OUT"
info "backup through shelld took $(( $(date +%s) - t0 )) s"
check "the admin backs up to the drive through shelld (a job)" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && [ \"\$(ls /run/deltos/drives/usb1 | wc -l)\" = 1 ]"
# when the box was last backed up (docs/box-backup.md §7): root's, deltd's group may read it
ST=/var/lib/deltos/last-backup/stamp.json
check "the box notes the backup's time where deltd can read it and nobody else" bash -c "[ \"\$(stat -c '%a %U %G' /var/lib/deltos/last-backup)\" = '2750 root deltos-deltd' ] && [ \"\$(stat -c '%a %U %G' $ST)\" = '640 root deltos-deltd' ] && runuser -u deltos-deltd -- cat $ST | grep -q '\"at\":' && ! runuser -u nobody -- cat $ST 2>/dev/null"
: > /run/deltos/drives/usb1/notes-0.1.0.deltos-addon; echo x > /run/deltos/drives/usb1/notes-0.1.0.deltos-addon.minisig
r=$(SA "{\"call\":\"list\",\"listing\":\"addon_sources\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
check "shelld lists the add-on bundle on the drive" bash -c "echo '$r' | grep -q 'drive-usb1/notes-0.1.0.deltos-addon'"
j=$(JOB "$(ACT install_addon '{"source":"drive-usb1/notes-0.1.0.deltos-addon","id":"notes","version":"0.1.0"}' "$ADMIN_COOKIE" true)"); echo "# $j" >> "$OUT"
check "an add-on is refused while the box has no add-on key (failed_signature)" bash -c "echo '$j' | grep -q failed_signature && [ ! -e /usr/lib/deltos/apps/notes ]"
# Health and services (docs/shelld.md, stage 11): what the real systemd says
r=$(SA "{\"call\":\"list\",\"listing\":\"services\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}"); echo "# $r" >> "$OUT"
check "shelld lists the five base services, every one healthy with its memory" python3 -c "
import json,sys; s=json.loads(sys.argv[1])['ok']['services']
assert sorted(x['name'] for x in s)==['dns-dhcp','health','home','hotspot','identity'], s
assert all(x['health']=='healthy' and (x['memory_bytes'] or 0)>0 for x in s), s" "$r"
check "shelld reads the box's load and memory" python3 -c "
import json,sys; b=json.loads(sys.argv[1])['ok']['box']; assert b['load'] and b['memory_total_bytes']>0, b" "$r"
r=$(SA "{\"call\":\"list\",\"listing\":\"service_log\",\"name\":\"home\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
check "shelld gives deltd's recent log lines" python3 -c "import json,sys; assert json.loads(sys.argv[1])['ok']['lines'], sys.argv[1]" "$r"
t0=$(date +%s)
j=$(JOB "$(ACT restart_service '{"name":"dns-dhcp"}' "$ADMIN_COOKIE" true)"); echo "# $j" >> "$OUT"
check "the admin restarts DNS and DHCP by name through shelld (a job)" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && [ \"\$(systemctl show -p ActiveEnterTimestamp --timestamp=unix --value deltos-dnsmasq.service | tr -d @)\" -ge $t0 ]"
if until_t 20 bash -c "[ \"\$($P dig +short +time=2 +tries=1 @10.42.0.1 printer.deltos.lan | head -1)\" = 10.42.0.20 ]"; then ok "after the restart the phone still resolves the approved name"; else bad "after the restart the phone still resolves the approved name"; fi
r=$(ACT restart_service '{"name":"ssh"}' "$ADMIN_COOKIE" true); j=$(JOB "$r")
check "shelld restarts only a service a DeltOS manifest names" bash -c "echo '$j' | grep -q '\"state\":\"failed\"'"
# Storage and drives (docs/shelld.md section 3.3): a real USB stick
modprobe usb-storage 2>/dev/null || true
until_t 30 bash -c "lsblk -dno TRAN | grep -qx usb" || true
STICK=$(lsblk -dnpo NAME,TRAN | awk '$2=="usb"{print $1; exit}'); SID=$(basename "${STICK:-none}")
info "USB stick: ${STICK:-none}"
check "the emulated USB stick is there and formatted FAT" bash -c "[ -b '$STICK' ] && mkfs.vfat -n CLASSUSB '$STICK' && udevadm settle"
r=$(SA "{\"call\":\"list\",\"listing\":\"storage\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}"); echo "# $r" >> "$OUT"
check "shelld lists the stick by its kernel name as FAT, and never the box's own disk" python3 -c "
import json,sys; o=json.loads(sys.argv[1])['ok']; d={x['id']:x for x in o['drives']}
assert d['$SID']['fstype']=='vfat' and d['$SID']['supported'] and not d['$SID']['open'], d
assert not any(k.startswith('vd') for k in d), d
assert o['space']['free_bytes']>0 and o['space']['packs_bytes']>0, o['space']" "$r"
r=$(ACT mount_removable "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
check "the admin opens the stick through shelld, read-only, nothing on it can run" bash -c "echo '$r' | grep -q '\"open\":true' && findmnt -no OPTIONS /run/deltos/drives/$SID | grep -q '^ro,nosuid,nodev,noexec'"
check "nothing can be written to a drive opened to read" bash -c "! touch /run/deltos/drives/$SID/x 2>/dev/null"
r=$(ACT eject_removable "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true)
check "ejecting it unmounts it and takes its folder away" bash -c "echo '$r' | grep -q ejected && ! findmnt /run/deltos/drives/$SID >/dev/null && [ ! -e /run/deltos/drives/$SID ]"
r=$(ACT mount_removable "{\"drive\":\"$SID\",\"for_backup\":true}" "$ADMIN_COOKIE" true)
check "opened for a backup it is writable, still never running programs" bash -c "findmnt -no OPTIONS /run/deltos/drives/$SID | grep -q '^rw,nosuid,nodev,noexec'"
j=$(JOB "$(ACT start_backup "{\"drive\":\"$SID\",\"passphrase\":\"vm stick backup passphrase\"}" "$ADMIN_COOKIE" true)"); echo "# $j" >> "$OUT"
check "a backup is written to the stick the box opened" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && ls /run/deltos/drives/$SID/deltos-backup-*.age >/dev/null"
# the support file carries the box's week of health from deltos-healthd (docs/shelld.md §3.6)
r=$(ACT save_support_file "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
check "the support file on the stick carries the box's health history, read by shelld" python3 -c "
import glob, json
f = sorted(glob.glob('/run/deltos/drives/$SID/deltos-support-*.json'))[-1]
h = json.load(open(f))['health']
assert isinstance(h.get('hours'), list) and h['hours'] and isinstance(h.get('events'), list) and h['summary']['running'], h
"
r=$(ACT eject_removable "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true)
check "and ejected again" bash -c "echo '$r' | grep -q ejected && ! findmnt /run/deltos/drives/$SID >/dev/null"
r=$(ACT mount_removable '{"drive":"vda1"}' "$ADMIN_COOKIE" true)
check "the box's own disk is never opened as a drive" bash -c "echo '$r' | grep -q invalid_request && ! findmnt /run/deltos/drives/vda1 >/dev/null"
# Power and time (docs/shelld.md section 3.4): the real timedatectl and clock
r=$(SA "{\"call\":\"list\",\"listing\":\"clock\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}"); echo "# ${r:0:300}" >> "$OUT"
ZONE0=$(timedatectl show -p Timezone --value)
check "shelld reads the box's clock: its time zone, trusted, and the box's list of zones" python3 -c "
import json,sys; o=json.loads(sys.argv[1])['ok']
assert o['time_zone']=='$ZONE0' and o['trusted'] and 'Africa/Nairobi' in o['time_zones'], o['time_zone']" "$r"
SYNCED=$(timedatectl show -p NTPSynchronized --value); info "NTP synchronised: $SYNCED"
j=$(JOB "$(ACT set_clock "{\"unix_seconds\":$(date +%s),\"time_zone\":\"Africa/Nairobi\"}" "$ADMIN_COOKIE" true)"); echo "# $j" >> "$OUT"
if [ "$SYNCED" = yes ]; then
  check "a box keeping time from the internet refuses a time from a device" bash -c "echo '$j' | grep -q 'from the internet'"
  j=$(JOB "$(ACT set_clock '{"time_zone":"Africa/Nairobi"}' "$ADMIN_COOKIE" true)")
else
  check "the admin sets the clock from their device through shelld, and deltos-tls checks the certificates" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && echo '$j' | grep -q '\"certificates\":\"checked\"'"
fi
check "the time zone is set through the real timedatectl" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && [ \"\$(timedatectl show -p Timezone --value)\" = Africa/Nairobi ]"
j=$(JOB "$(ACT set_clock "{\"time_zone\":\"$ZONE0\"}" "$ADMIN_COOKIE" true)")
check "and back" bash -c "[ \"\$(timedatectl show -p Timezone --value)\" = '$ZONE0' ]"
r=$(ACT set_clock '{"unix_seconds":0}' "$ADMIN_COOKIE" true)
check "a time from 1970 (a box with no clock battery) is refused" bash -c 'echo "$1" | grep -q invalid_request' _ "$r"; echo "# $r" >> "$OUT"
r=$(ACT power_box '{"what":"restart"}' "$ADMIN_COOKIE" true)
check "restarting the box asks for the password again" bash -c "echo '$r' | grep -q confirmation_required && systemctl is-active --quiet deltos-deltd.service"
# Packs through shelld (docs/shelld.md section 7). A throwaway test key and
# two signed editions of a small pack, made here; a real box trusts only the
# project's key, which nobody has made yet.
check "the pack checker is installed and has its own user" bash -c "[ -x /usr/lib/deltos/bin/deltos-pack-check ] && id -u deltos-packcheck >/dev/null && [ \"\$(id -u deltos-packcheck)\" != 0 ]"
VP=/root/vm-packs; $S/bin/vm_test_pack $VP
ATLAS=20000000-0000-4000-8000-000000000002; OTHER=30000000-0000-4000-8000-000000000003
cp $VP/atlas.wax $VP/atlas.wax.minisig $VP/unsigned.wax /run/deltos/drives/usb1/
r=$(SA "{\"call\":\"list\",\"listing\":\"pack_sources\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}"); echo "# $r" >> "$OUT"
check "shelld lists the packs on the drive, and which are signed" bash -c "echo '$r' | grep -q '\"signed\":true,\"source\":\"drive-usb1/atlas.wax\"' && echo '$r' | grep -q '\"signed\":false,\"source\":\"drive-usb1/unsigned.wax\"'"
j=$(JOB "$(ACT install_pack "{\"source\":\"drive-usb1/atlas.wax\",\"archive_uuid\":\"$ATLAS\"}" "$ADMIN_COOKIE" true)"); echo "# $j" >> "$OUT"
check "a pack is refused while the box has no pack key (failed_signature)" bash -c "echo '$j' | grep -q failed_signature && [ ! -e /var/lib/deltos/packs/$ATLAS.wax ]"
install -d -m 0755 /etc/deltos-vm-test && install -m 0644 $VP/pack.pub /etc/deltos-vm-test/pack.pub
echo "DELTOS_SHELLD_KEY_ARGS=--pack-key /etc/deltos-vm-test/pack.pub" > /usr/lib/deltos/shelld.env
systemctl restart deltos-shelld; until_t 20 test -S /run/deltos/shelld/shelld.sock >/dev/null || true; sleep 1
t0=$(date +%s)
j=$(JOB "$(ACT install_pack "{\"source\":\"drive-usb1/atlas.wax\",\"archive_uuid\":\"$ATLAS\"}" "$ADMIN_COOKIE" true)"); echo "# $j" >> "$OUT"
info "install_pack of a 29 kB pack took $(( $(date +%s) - t0 )) s"
check "the admin installs a signed pack from the drive through shelld (a job)" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && cmp -s $VP/atlas.wax /var/lib/deltos/packs/$ATLAS.wax"
check "the pack is root's and readable, its storage is deltd's, staging is pass-through and empty" bash -c "[ \"\$(stat -c '%a %U' /var/lib/deltos/packs/$ATLAS.wax)\" = '644 root' ] && [ \"\$(stat -c '%a %U' /var/lib/deltos/packs-data/$ATLAS)\" = '750 deltos-deltd' ] && [ \"\$(stat -c '%a %U' /var/lib/deltos/packs/.staging)\" = '711 root' ] && [ -z \"\$(ls -A /var/lib/deltos/packs/.staging)\" ]"
if until_t 20 bash -c "G $J/admin https /packs >/dev/null; grep -q $ATLAS $J/admin.out"; then ok "deltd serves the new pack with no restart"; else bad "deltd serves the new pack with no restart"; fi
cp $VP/atlas-2.wax /run/deltos/drives/usb1/atlas.wax; cp $VP/atlas-2.wax.minisig /run/deltos/drives/usb1/atlas.wax.minisig
j=$(JOB "$(ACT install_pack "{\"source\":\"drive-usb1/atlas.wax\",\"archive_uuid\":\"$ATLAS\"}" "$ADMIN_COOKIE" true)"); echo "# $j" >> "$OUT"
check "a newer edition installs as an update" bash -c "echo '$j' | grep -q '\"done\":\"updated\"' && cmp -s $VP/atlas-2.wax /var/lib/deltos/packs/$ATLAS.wax"
r=$(ACT roll_back_pack "{\"archive_uuid\":\"$ATLAS\"}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
check "the update is rolled back to the first edition, byte for byte, with its own signature" bash -c "echo '$r' | grep -q rolled_back && cmp -s $VP/atlas.wax /var/lib/deltos/packs/$ATLAS.wax && cmp -s $VP/atlas.wax.minisig /var/lib/deltos/packs/$ATLAS.wax.minisig"
j=$(JOB "$(ACT install_pack "{\"source\":\"drive-usb1/unsigned.wax\",\"archive_uuid\":\"$OTHER\"}" "$ADMIN_COOKIE" true)"); echo "# $j" >> "$OUT"
check "an unsigned pack is refused even with a key (failed_signature)" bash -c "echo '$j' | grep -q failed_signature && [ ! -e /var/lib/deltos/packs/$OTHER.wax ]"
r=$(ACT remove_pack "{\"archive_uuid\":\"$ATLAS\"}" "$ADMIN_COOKIE" true)
check "removing a pack without the password again is refused" bash -c "echo '$r' | grep -q confirmation_required"
D=$(SA "{\"call\":\"describe\",\"action\":\"remove_pack\",\"args\":{\"archive_uuid\":\"$ATLAS\"}}" | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"]["args_digest"])')
T=$(runuser -u deltos-deltd -- python3 $SC "{\"call\":\"issue_ticket\",\"ctx\":{\"https\":true},\"token\":\"$ADMIN_COOKIE\",\"password\":\"$ADMIN_PW\",\"action\":\"remove_pack\",\"args_digest\":\"$D\"}" /run/deltos/identity/identityd.sock | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"])')
r=$(SA "{\"call\":\"act\",\"action\":\"remove_pack\",\"args\":{\"archive_uuid\":\"$ATLAS\"},\"session\":\"$ADMIN_COOKIE\",\"over_https\":true,\"ticket\":\"$T\"}"); echo "# $r" >> "$OUT"
check "with the password again, the pack and its storage are removed" bash -c "echo '$r' | grep -q '\"done\":\"removed\"' && [ ! -e /var/lib/deltos/packs/$ATLAS.wax ] && [ ! -e /var/lib/deltos/packs-data/$ATLAS ]"
if until_t 20 bash -c "G $J/admin https /packs >/dev/null; ! grep -q $ATLAS $J/admin.out"; then ok "deltd stops serving the removed pack with no restart"; else bad "deltd stops serving the removed pack"; fi
cp $VP/atlas.wax /run/deltos/drives/usb1/atlas.wax; cp $VP/atlas.wax.minisig /run/deltos/drives/usb1/atlas.wax.minisig
j=$(JOB "$(ACT install_pack "{\"source\":\"drive-usb1/atlas.wax\",\"archive_uuid\":\"$ATLAS\"}" "$ADMIN_COOKIE" true)"); echo "# $j" >> "$OUT"
check "the older edition cannot come back after the box had the newer one (failed_rollback)" bash -c "echo '$j' | grep -q failed_rollback"
ACTC() { local d t; d=$(SA "{\"call\":\"describe\",\"action\":\"$1\",\"args\":$2}" | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"]["args_digest"])')
  t=$(runuser -u deltos-deltd -- python3 $SC "{\"call\":\"issue_ticket\",\"ctx\":{\"https\":true},\"token\":\"$ADMIN_COOKIE\",\"password\":\"$ADMIN_PW\",\"action\":\"$1\",\"args_digest\":\"$d\"}" /run/deltos/identity/identityd.sock | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"])')
  SA "{\"call\":\"act\",\"action\":\"$1\",\"args\":$2,\"session\":\"$ADMIN_COOKIE\",\"over_https\":true,\"ticket\":\"$t\"}"; }
JOBL() { local id i=0 j; id=$(echo "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"]["job"])') || return 1
  while [ $i -lt 600 ]; do j=$(SA "{\"call\":\"job\",\"job\":\"$id\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
    echo "$j" | grep -q finished_at && { echo "$j"; return 0; }; i=$((i+1)); sleep 1; done; return 1; }
# Add-ons run (docs/addon-platform.md, stage 34): Podman under systemd. A
# throwaway add-on key and a signed bundle whose one image is this box's own
# busybox serving a page, made here; the platform add-on it stands on from
# its draft manifest. The base floors are not all measured, so the fit check
# cannot tell and the admin accepts that with the password again.
check "Podman is on the box, and the containers' user range is set aside" bash -c "podman --version && grep -q '^containers:2147483647:2147483648' /etc/subuid && grep -q '^containers:2147483647:2147483648' /etc/subgid"
info "$(podman --version)"
check "podman and crun run unconfined, so containers can be stopped and healed (Ubuntu bug 2040483)" bash -c "[ -L /etc/apparmor.d/disable/crun ] && [ -L /etc/apparmor.d/disable/podman ] && ! grep -q '^\(crun\|podman\) ' /sys/kernel/security/apparmor/profiles"
check "nothing of Podman runs before an add-on: its API socket, auto-update and restart service are masked" bash -c "! systemctl is-active --quiet podman.socket && ! systemctl is-active --quiet podman-auto-update.timer && [ \"\$(systemctl is-enabled podman.socket podman-auto-update.timer podman-restart.service | sort -u)\" = masked ] && ! pgrep -x podman && ! pgrep -x conmon"
VA=/root/vm-addon; $S/bin/vm_test_addon $VA /bin/busybox arm64
install -m 0644 $VA/addon.pub /etc/deltos-vm-test/addon.pub
echo "DELTOS_SHELLD_KEY_ARGS=--pack-key /etc/deltos-vm-test/pack.pub --addon-key /etc/deltos-vm-test/addon.pub" > /usr/lib/deltos/shelld.env
systemctl restart deltos-shelld; until_t 20 test -S /run/deltos/shelld/shelld.sock >/dev/null || true; sleep 1
cp $VA/*.deltos-addon $VA/*.deltos-addon.minisig /run/deltos/drives/usb1/
j=$(JOBL "$(ACTC install_addon '{"source":"drive-usb1/platform-0.1.0.deltos-addon","id":"platform","version":"0.1.0","accept_unmeasured":true}')"); echo "# $j" >> "$OUT"
check "the platform add-on installs (the fit check cannot tell; accepted with the password again)" bash -c "echo '$j' | grep -q '\"state\":\"done\"'"
t0=$(date +%s)
j=$(JOBL "$(ACTC install_addon '{"source":"drive-usb1/vmweb-0.1.0.deltos-addon","id":"vmweb","version":"0.1.0","accept_unmeasured":true}')"); echo "# $j" >> "$OUT"
info "install_addon of a $(( $(stat -c %s $VA/vmweb-0.1.0.deltos-addon) / 1024 )) kB add-on, image loaded and started healthy, took $(( $(date +%s) - t0 )) s"
AU=deltos-addon-vmweb-web.service; AC=deltos-vmweb-web
echo "$j" | grep -q '"state":"done"' || { journalctl -b -u $AU --no-pager | tail -30; podman images; podman ps -a; } >> "$OUT" 2>&1
# the platform's own cost, measured (docs/addon-platform.md §11): what its
# packages take on disk and what each
# container adds beside the add-on's own server (conmon and catatonit)
PODMAN_PKGS="podman crun conmon catatonit netavark aardvark-dns golang-github-containers-common golang-github-containers-image libsubid4 libyajl2"
echo "platform_packages_installed_kib=$(dpkg-query -W -f '${Installed-Size}\n' $PODMAN_PKGS 2>/dev/null | awk '{s+=$1} END {print s+0}')" >> $M
check "an add-on installs through shelld: its image loaded under the box's tag, its unit written and running" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && podman image exists localhost/deltos/vmweb/web:0.1.0 && [ -f /etc/systemd/system/$AU ] && systemctl is-active --quiet $AU && systemctl is-enabled --quiet $AU"
check "it serves its page on its loopback port, 127.0.0.1:30000" bash -c "curl -s --max-time 10 http://127.0.0.1:30000/ | grep -q 'Served by a DeltOS add-on'"
check "and on no other address" bash -c "! curl -s --max-time 5 http://10.42.0.1:30000/"
# reached through deltd at its own name with a one-time code (docs/addon-platform.md §8, §9)
check "deltd is told where the add-on answers: vmweb.deltos.lan on port 30000" python3 -c "
import json; r=[a for a in json.load(open('/etc/deltos/addon-routes.json'))['apps'] if a['id']=='vmweb']
assert r and r[0]['host']=='vmweb' and r[0]['port']==30000 and r[0]['running'], r"
check "its permission joins the role editor's list, given to teachers as its manifest asks" bash -c "[ \"\$(G $J/admin https /roles)\" = 200 ] && python3 -c \"
import json; v=json.load(open('$J/admin.out')); assert 'vmweb.use' in v['permissions']
assert 'vmweb.use' in [r for r in v['items'] if r['name']=='teacher'][0]['permissions']\""
check "the admin's launcher lists the add-on" bash -c "[ \"\$(G $J/admin https /launcher)\" = 200 ] && grep -q '\"vmweb.deltos.lan\"' $J/admin.out"
check "without the box's door a phone gets the box's own page, never the add-on (403)" bash -c "[ \"\$($P curl -s --max-time 10 --cacert $CA -o /tmp/nodoor.html -w %{http_code} https://vmweb.deltos.lan/)\" = 403 ] && grep -q 'Open this add-on from DeltOS' /tmp/nodoor.html"
code=$(W $J/admin https POST /apps/vmweb/open); AURL=$(jf $J/admin.out "['url']"); echo "# open: $code $AURL" >> "$OUT"
check "opening it gives a one-time address on its own name" bash -c "[ $code = 200 ] && case '$AURL' in https://vmweb.deltos.lan/.deltos/enter?code=*) true;; *) false;; esac"
rm -f $J/door
check "the phone follows it and the add-on's page comes through deltd over HTTPS" bash -c "$P curl -s --max-time 20 --cacert $CA -c $J/door -b $J/door -L '$AURL' | grep -q 'Served by a DeltOS add-on'"
check "the address works once only" bash -c "[ \"\$($P curl -s --max-time 10 --cacert $CA -o /dev/null -w %{http_code} '$AURL')\" = 403 ]"
check "the door cookie is the add-on host's own: __Host-, no Domain" bash -c "grep -q '__Host-deltos-app' $J/door && ! grep -q '^\.deltos.lan' $J/door"
CPID=$(podman inspect -f '{{.State.Pid}}' $AC 2>/dev/null)
{ echo "addon_conmon_rss_kib=$(ps -o rss= -C conmon | awk '{s+=$1} END {print s+0}')"
  echo "addon_init_rss_kib=$(ps -o rss= -p $CPID | awk '{print $1+0}')"
  echo "addon_server_rss_kib=$(ps -o rss= --ppid $CPID | awk '{s+=$1} END {print s+0}')"
  echo "addon_unit_memory_bytes=$(systemctl show -p MemoryCurrent --value $AU)"
  echo "addon_container_storage_kib=$(du -sk /var/lib/containers/storage 2>/dev/null | cut -f1)"
  echo "addon_bundle_bytes=$(stat -c %s $VA/vmweb-0.1.0.deltos-addon)"; } >> $M

check "its server runs as an unprivileged user from the containers' range, with no capabilities" bash -c "[ \"\$(stat -c %u /proc/$CPID)\" -ge 2147483647 ] && grep -q '^CapEff:[[:space:]]*0000000000000000' /proc/$CPID/status"
check "its memory is limited to the manifest's guard (64 MiB) and its processes to 256" bash -c "[ \"\$(systemctl show -p ControlGroup --value $AU)\" ] && [ \"\$(podman inspect -f '{{.HostConfig.Memory}} {{.HostConfig.PidsLimit}}' $AC)\" = '67108864 256' ]"
r=$(SA "{\"call\":\"list\",\"listing\":\"services\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}"); echo "# $r" >> "$OUT"
check "Health and services lists the add-on's service beside the base ones, healthy" python3 -c "
import json,sys; s={x['name']:x for x in json.loads(sys.argv[1])['ok']['services']}
assert s['vmweb/web']['health']=='healthy', s.get('vmweb/web')" "$r"
IF=$(nft list table inet deltos_addons 2>/dev/null | grep -o 'iifname \"dla[0-9a-f]*\" drop' | head -1)
check "the add-on firewall keeps its network from the internet" bash -c "[ -n '$IF' ] && ip link show $(echo "$IF" | cut -d'"' -f2)"
w=$(podman exec $AC /bin/busybox wget -q -T 8 -O /dev/null http://10.0.2.2:9/ 2>&1); info "a container reaching past the box: ${w:-reached it}"
check "a container cannot reach past the box (timed out, not refused)" bash -c "echo '$w' | grep -qi 'timed out'"
# healed when frozen (Track E §23.5): its health check stops passing, Podman
# kills it and systemd starts it again
n0=$(systemctl show -p NRestarts --value $AU); t0=$(date +%s)
# the server itself (process 1 is Podman's small init, which passes signals on)
FP=$(podman inspect -f '{{.State.Pid}}' $AC); SRV=$(pgrep -P "$FP" | head -1); kill -STOP "${SRV:-$FP}"
if until_t 240 bash -c "[ \"\$(systemctl show -p NRestarts --value $AU)\" -gt $n0 ] && systemctl is-active --quiet $AU && curl -s --max-time 5 http://127.0.0.1:30000/ | grep -q Served"; then ok "a frozen add-on is found by its health check, killed and started again"; else bad "a frozen add-on is found by its health check, killed and started again"; fi
info "frozen add-on serving again after $(( $(date +%s) - t0 )) s"
r=$(ACT set_addon_running '{"id":"vmweb","on":false}' "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
check "the admin stops the add-on: its unit stopped and not started at boot" bash -c "echo '$r' | grep -q '\"ok\"' && ! systemctl is-active --quiet $AU && ! systemctl is-enabled --quiet $AU && ! curl -s --max-time 5 http://127.0.0.1:30000/"
if until_t 10 bash -c "[ \"\$($P curl -s --max-time 10 --cacert $CA -b $J/door -o /dev/null -w %{http_code} https://vmweb.deltos.lan/)\" = 503 ]"; then ok "through deltd a stopped add-on says it is switched off (503)"; else bad "through deltd a stopped add-on says it is switched off (503)"; fi
r=$(ACT set_addon_running '{"id":"vmweb","on":true}' "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
if until_t 120 bash -c "systemctl is-active --quiet $AU && curl -s --max-time 5 http://127.0.0.1:30000/ | grep -q Served"; then ok "and starts it again"; else bad "and starts it again"; fi
# update and roll back (docs/addon-platform.md section 17): a new version
# replaces the running one, one that never passes its health check is taken
# back out and the version before runs again, and the admin goes back
VL() { SA "{\"call\":\"list\",\"listing\":\"addons\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}" | python3 -c 'import json,sys; a=[x for x in json.load(sys.stdin)["ok"]["apps"] if x["id"]=="vmweb"][0]; print(a["version"], a.get("previous"))'; }
echo kept > /var/lib/deltos/apps/vmweb/marker
t0=$(date +%s)
j=$(JOBL "$(ACTC update_addon '{"source":"drive-usb1/vmweb-0.2.0.deltos-addon","id":"vmweb","version":"0.2.0","accept_unmeasured":true}')"); echo "# $j" >> "$OUT"
info "update_addon to 0.2.0 took $(( $(date +%s) - t0 )) s"; v=$(VL)
check "the admin updates the add-on: 0.2.0 serves, 0.1.0 kept to go back to" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && curl -s --max-time 10 http://127.0.0.1:30000/ | grep -q 'version 0.2.0' && [ '$v' = '0.2.0 0.1.0' ] && podman image exists localhost/deltos/vmweb/web:0.2.0 && podman image exists localhost/deltos/vmweb/web:0.1.0"
check "the open door goes on to the new version through deltd" bash -c "$P curl -s --max-time 20 --cacert $CA -b $J/door https://vmweb.deltos.lan/ | grep -q 'version 0.2.0'"
t0=$(date +%s)
j=$(JOBL "$(ACTC update_addon '{"source":"drive-usb1/vmweb-0.3.0.deltos-addon","id":"vmweb","version":"0.3.0","accept_unmeasured":true}')"); echo "# $j" >> "$OUT"
info "an update that never passes its health check was given up after $(( $(date +%s) - t0 )) s"; v=$(VL)
check "an update that never passes its health check fails and the version before serves again" bash -c "echo '$j' | grep -q '\"state\":\"failed' && systemctl is-active --quiet $AU && curl -s --max-time 10 http://127.0.0.1:30000/ | grep -q 'version 0.2.0' && [ '$v' = '0.2.0 0.1.0' ]"
check "and nothing of the broken version is left: no image, no programs" bash -c "! podman image exists localhost/deltos/vmweb/web:0.3.0 && [ ! -e /usr/lib/deltos/apps/vmweb/0.3.0 ]"
t0=$(date +%s)
r=$(JOBL "$(ACT roll_back_addon '{"id":"vmweb","version":"0.1.0"}' "$ADMIN_COOKIE" true)"); echo "# $r" >> "$OUT"
info "roll_back_addon to 0.1.0 took $(( $(date +%s) - t0 )) s"
until_t 120 bash -c "systemctl is-active --quiet $AU && curl -s --max-time 5 http://127.0.0.1:30000/ | grep -q 'version 0.1.0'"; v=$(VL)
check "the admin goes back to 0.1.0 (a job) and it serves" bash -c "echo '$r' | grep -q '\"state\":\"done\"' && curl -s --max-time 5 http://127.0.0.1:30000/ | grep -q 'version 0.1.0' && [ '$v' = '0.1.0 0.2.0' ]"
r=$(ACTC remove_addon '{"id":"vmweb","keep_data":true}'); echo "# $r" >> "$OUT"
j=$(echo "$r" | grep -q '"job"' && JOBL "$r" || echo "$r"); echo "# $j" >> "$OUT"
check "removing the add-on stops it and takes its unit, images, network and firewall rule" bash -c "! systemctl is-active --quiet $AU && [ ! -e /etc/systemd/system/$AU ] && ! podman image exists localhost/deltos/vmweb/web:0.1.0 && ! podman image exists localhost/deltos/vmweb/web:0.2.0 && ! podman network exists deltos-vmweb && ! nft list table inet deltos_addons | grep -q drop && [ ! -e /usr/lib/deltos/apps/vmweb ]"
check "the admin chose to keep its data, and it is kept" bash -c "[ \"\$(cat /var/lib/deltos/apps/vmweb/marker)\" = kept ]"
rm -rf /var/lib/deltos/apps/vmweb
# Video and music (docs/media-hub.md): DeltOS's own app, one static program,
# from a bundle built by system/addons/media-hub/build.sh, signed here with
# the throwaway key. Only when run.sh was given --media-hub.
MB=$(ls $S/media-hub/media-hub-*.deltos-addon 2>/dev/null | head -1)
if [ -n "$MB" ]; then
  MV=$(basename "$MB" .deltos-addon); MV=${MV#media-hub-}
  $S/bin/vm_test_addon /root/vm-addon-2 /bin/busybox arm64 --sign "$MB"
  install -m 0644 /root/vm-addon-2/addon.pub /etc/deltos-vm-test/addon.pub
  systemctl restart deltos-shelld; until_t 20 test -S /run/deltos/shelld/shelld.sock >/dev/null || true; sleep 1
  mkdir -p /run/deltos/drives/usb2 && mount --bind -o ro $S/media-hub /run/deltos/drives/usb2
  JOBW() { local id i=0 j; id=$(echo "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"]["job"])') || return 1
    while [ $i -lt "$2" ]; do j=$(SA "{\"call\":\"job\",\"job\":\"$id\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
      echo "$j" | grep -q finished_at && { echo "$j"; return 0; }; i=$((i+5)); sleep 5; done; return 1; }
  MU=deltos-addon-media-hub-media.service
  free_before=$(awk '/MemAvailable/{print $2}' /proc/meminfo)
  t0=$(date +%s)
  j=$(JOBW "$(ACTC install_addon "{\"source\":\"drive-usb2/media-hub-$MV.deltos-addon\",\"id\":\"media-hub\",\"version\":\"$MV\",\"accept_unmeasured\":true}")" 1800); echo "# $j" >> "$OUT"
  info "install_addon of Video and music took $(( $(date +%s) - t0 )) s"
  check "Video and music installs from its signed bundle and runs" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && podman image exists localhost/deltos/media-hub/media:$MV && systemctl is-active --quiet $MU"
  [ "$(echo "$j" | grep -c '"state":"done"')" = 1 ] || { journalctl -u $MU --no-pager | tail -60 >> "$OUT"; }
  check "the curator permission joins the roles: teacher has media.curate and media.watch, student media.watch" bash -c "[ \"\$(G $J/admin https /roles)\" = 200 ] && python3 -c \"
import json; v={r['name']:r['permissions'] for r in json.load(open('$J/admin.out'))['items']}
assert 'media.curate' in v['teacher'] and 'media.watch' in v['teacher'] and 'media.watch' in v['student'] and 'media.curate' not in v['student'], v\""
  # a student, signed in with a card over plain HTTP
  code=$(W $J/admin https POST "/classes/5a/members/$STUDENT/sign-in-card" ''); MCARD=$(jf $J/admin.out "['code']")
  # a new card replaces the student's card, so the phone's checks below use this one
  CARD=$MCARD
  rm -f $J/mstu $J/mstu.csrf; code=$(W $J/mstu http POST /session "{\"sign_in_code\":\"$MCARD\"}")
  code=$(W $J/mstu http POST /apps/media-hub/open); SURL=$(jf $J/mstu.out "['url']"); echo "# student open: $code $SURL" >> "$OUT"
  check "a student opens Video and music from DeltOS over plain HTTP" bash -c "[ $code = 200 ] && case '$SURL' in http://media.deltos.lan/.deltos/enter?code=*) true;; *) false;; esac"
  rm -f $J/mdoor; $P curl -s --max-time 60 -c $J/mdoor -b $J/mdoor -L "$SURL" -D /tmp/m-stu.head -o /tmp/m-stu.html
  check "the student lands on the app's page, through deltd, with no inline script allowed" bash -c "grep -q '<title>Video and music</title>' /tmp/m-stu.html && grep -qi \"^content-security-policy: default-src 'none'; script-src 'self'\" /tmp/m-stu.head"
  MS() { $P curl -s --max-time 60 -b $J/mdoor "$@"; }
  MA() { $P curl -s --max-time 60 --cacert $CA -b $J/mdoor2 "$@"; }
  export -f MS MA
  check "the app knows the student by deltd's headers, not as the curator, and says no folders are given yet" bash -c "MS http://media.deltos.lan/api/library | python3 -c \"import json,sys; v=json.load(sys.stdin); assert v['you']['curate'] is False and v['folders_given'] is False and v['items']==[], v\""
  # the admin (who holds everything) over HTTPS: the curator
  code=$(W $J/admin https POST /apps/media-hub/open); AURL2=$(jf $J/admin.out "['url']")
  rm -f $J/mdoor2; $P curl -s --max-time 60 --cacert $CA -c $J/mdoor2 -b $J/mdoor2 -L "$AURL2" -o /dev/null
  check "the admin over HTTPS is the library's curator" bash -c "MA https://media.deltos.lan/api/library | python3 -c \"import json,sys; v=json.load(sys.stdin); assert v['you']['curate'] is True, v\""
  check "a page on another site cannot change anything (403)" bash -c "[ \"\$(MS -o /dev/null -w %{http_code} -X PUT -H 'Origin: http://evil.example' -H 'Content-Type: application/json' -d '{\"id\":\"video/a.mp4\",\"seconds\":50}' http://media.deltos.lan/api/place)\" = 403 ]"
  # Folders from drives (docs/media-hub.md §4, stage 41): a lesson video on
  # the USB stick, given to Video and music read-only, listed and played by
  # byte range through deltd; ejecting takes it away.
  if [ -f $S/media-hub/lesson.webm ] && [ -b "${STICK:-none}" ]; then
    r=$(ACT mount_removable "{\"drive\":\"$SID\",\"for_backup\":true}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
    mkdir -p /run/deltos/drives/$SID/Lessons && cp $S/media-hub/lesson.webm /run/deltos/drives/$SID/Lessons/ && printf 'WEBVTT\n\n00:00.000 --> 00:02.000\nA lesson\n' > /run/deltos/drives/$SID/Lessons/lesson.vtt && sync
    r=$(ACT eject_removable "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
    r=$(ACT mount_removable "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
    r=$(SA "{\"call\":\"list\",\"listing\":\"addon_folders\",\"name\":\"media-hub\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}"); echo "# $r" >> "$OUT"
    check "Box settings offers the stick's top-level folders to Video and music" bash -c "echo '$r' | grep -q '\"folders\":\[\"Lessons\"\]'"
    r=$(ACT set_addon_folder "{\"id\":\"media-hub\",\"drive\":\"$SID\",\"folder\":\"Lessons\",\"kind\":\"video\",\"on\":true}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
    check "the admin gives it the Lessons folder, bound read-only while it runs" bash -c "echo '$r' | grep -q '\"ok\"' && findmnt -rn -o TARGET,OPTIONS | grep '/var/lib/deltos/apps/media-hub/drives/video/' | grep -q '[ ,]ro[,]'"
    sleep 11
    check "the student's library lists the lesson, with its captions" bash -c "MS http://media.deltos.lan/api/library | python3 -c \"import json,sys; v=json.load(sys.stdin); i=[x for x in v['items'] if x['id']=='video/Lessons/lesson.webm']; assert i and i[0]['mime']=='video/webm' and i[0]['captions'] is True and v['folders_given'] is True, v\""
    check "the student plays it by byte range through deltd (206)" bash -c "MS -o /dev/null -D /tmp/m-range.txt -H 'Range: bytes=0-1023' http://media.deltos.lan/file/video/Lessons/lesson.webm && grep -q '^HTTP/1.1 206' /tmp/m-range.txt && grep -qi '^content-range: bytes 0-1023/' /tmp/m-range.txt && grep -qi '^content-type: video/webm' /tmp/m-range.txt"
    check "the whole file comes through unchanged" bash -c "[ \"\$(MS http://media.deltos.lan/file/video/Lessons/lesson.webm | sha256sum | cut -c1-64)\" = \"\$(sha256sum < $S/media-hub/lesson.webm | cut -c1-64)\" ]"
    check "the student's place is kept for the student only" bash -c "[ \"\$(MS -o /dev/null -w %{http_code} -X PUT -H 'Origin: http://media.deltos.lan' -H 'Content-Type: application/json' -d '{\"id\":\"video/Lessons/lesson.webm\",\"seconds\":12.5}' http://media.deltos.lan/api/place)\" = 200 ] && MS http://media.deltos.lan/api/library | grep -q '\"place\":12.5' && ! MA https://media.deltos.lan/api/library | grep -q '\"place\":12.5'"
    check "the curator hides it over HTTPS and the student can no longer list or play it" bash -c "[ \"\$(MA -o /dev/null -w %{http_code} -X PUT -H 'Origin: https://media.deltos.lan' -H 'Content-Type: application/json' -d '{\"id\":\"video/Lessons/lesson.webm\",\"hidden\":true}' https://media.deltos.lan/api/hidden)\" = 200 ] && ! MS http://media.deltos.lan/api/library | grep -q lesson.webm && [ \"\$(MS -o /dev/null -w %{http_code} http://media.deltos.lan/file/video/Lessons/lesson.webm)\" = 404 ]"
    check "a student cannot hide or show anything (403)" bash -c "[ \"\$(MS -o /dev/null -w %{http_code} -X PUT -H 'Origin: http://media.deltos.lan' -H 'Content-Type: application/json' -d '{\"id\":\"video/Lessons/lesson.webm\",\"hidden\":false}' http://media.deltos.lan/api/hidden)\" = 403 ]"
    MA -o /dev/null -X PUT -H 'Origin: https://media.deltos.lan' -H 'Content-Type: application/json' -d '{"id":"video/Lessons/lesson.webm","hidden":false}' https://media.deltos.lan/api/hidden
    r=$(ACT eject_removable "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
    sleep 11
    check "ejecting the stick lets go of the folder first, and the lesson leaves the list" bash -c "echo '$r' | grep -q ejected && ! findmnt /run/deltos/drives/$SID >/dev/null && ! MS http://media.deltos.lan/api/library | grep -q lesson.webm"
    r=$(ACT mount_removable "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
    sleep 11
    check "opening the stick again gives the folder back by itself" bash -c "MS http://media.deltos.lan/api/library | grep -q lesson.webm"
    # the student's place outlives the app restarting
    systemctl restart $MU; until_t 120 systemctl is-active --quiet $MU
    check "after the app restarts, the student's place is still there" bash -c "MS http://media.deltos.lan/api/library | grep -q '\"place\":12.5'"
    r=$(ACT eject_removable "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
  fi
  # what it costs (docs/media-hub.md §5)
  MPID=$(podman inspect -f '{{.State.Pid}}' deltos-media-hub-media 2>/dev/null)
  { echo "media_app_rss_kib=$(ps -o rss= --ppid $MPID | awk '{s+=$1} END {print s+0}')"
    echo "media_unit_memory_bytes=$(systemctl show -p MemoryCurrent --value $MU)"
    echo "media_mem_available_drop_kib=$(( free_before - $(awk '/MemAvailable/{print $2}' /proc/meminfo) ))"
    echo "media_data_kib=$(du -sk /var/lib/deltos/apps/media-hub/data 2>/dev/null | cut -f1)"
    echo "media_programs_kib=$(du -sk /usr/lib/deltos/apps/media-hub 2>/dev/null | cut -f1)"
    echo "media_bundle_bytes=$(stat -c %s "$MB")"; } >> $M
  grep '^media_' $M | sed 's/^/# /' >> "$OUT"
  check "the app runs as an unprivileged user from the containers' range, with no capabilities" bash -c "[ \"\$(stat -c %u /proc/$MPID)\" -ge 2147483647 ] && grep -q '^CapEff:[[:space:]]*0000000000000000' /proc/$MPID/status"
  r=$(ACTC remove_addon '{"id":"media-hub","keep_data":false}'); j=$(echo "$r" | grep -q '"job"' && JOBW "$r" 900 || echo "$r"); echo "# $j" >> "$OUT"
  check "removing Video and music takes its unit, its image and its data" bash -c "! systemctl is-active --quiet $MU && ! podman image exists localhost/deltos/media-hub/media:$MV && [ ! -e /usr/lib/deltos/apps/media-hub ] && [ ! -e /var/lib/deltos/apps/media-hub ]"
  umount /run/deltos/drives/usb2 2>/dev/null; rmdir /run/deltos/drives/usb2 2>/dev/null
fi
# Wiki (docs/wiki.md): DeltOS's own app, from a bundle built by
# system/addons/wiki/build.sh, signed here with a throwaway key. Only when
# run.sh was given --wiki.
WB=$(ls $S/wiki/wiki-*.deltos-addon 2>/dev/null | head -1)
if [ -n "$WB" ]; then
  WV=$(basename "$WB" .deltos-addon); WV=${WV#wiki-}
  $S/bin/vm_test_addon /root/vm-addon-3 /bin/busybox arm64 --sign "$WB"
  install -m 0644 /root/vm-addon-3/addon.pub /etc/deltos-vm-test/addon.pub
  systemctl restart deltos-shelld; until_t 20 test -S /run/deltos/shelld/shelld.sock >/dev/null || true; sleep 1
  mkdir -p /run/deltos/drives/usb3 && mount --bind -o ro $S/wiki /run/deltos/drives/usb3
  JOBW() { local id i=0 j; id=$(echo "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"]["job"])') || return 1
    while [ $i -lt "$2" ]; do j=$(SA "{\"call\":\"job\",\"job\":\"$id\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
      echo "$j" | grep -q finished_at && { echo "$j"; return 0; }; i=$((i+5)); sleep 5; done; return 1; }
  WU=deltos-addon-wiki-wiki.service
  t0=$(date +%s)
  j=$(JOBW "$(ACTC install_addon "{\"source\":\"drive-usb3/wiki-$WV.deltos-addon\",\"id\":\"wiki\",\"version\":\"$WV\",\"accept_unmeasured\":true}")" 1800); echo "# $j" >> "$OUT"
  info "install_addon of Wiki took $(( $(date +%s) - t0 )) s"
  check "Wiki installs from its signed bundle and runs" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && podman image exists localhost/deltos/wiki/wiki:$WV && systemctl is-active --quiet $WU"
  [ "$(echo "$j" | grep -c '"state":"done"')" = 1 ] || { journalctl -u $WU --no-pager | tail -60 >> "$OUT"; }
  check "its permissions join the roles: students read and write, teachers also manage" bash -c "[ \"\$(G $J/admin https /roles)\" = 200 ] && python3 -c \"
import json; v={r['name']:r['permissions'] for r in json.load(open('$J/admin.out'))['items']}
assert {'wiki.read','wiki.edit','wiki.manage'} <= set(v['teacher']) and {'wiki.read','wiki.edit'} <= set(v['student']) and 'wiki.manage' not in v['student'], v\""
  # the student (the phone's card is the current one) and the admin open it
  code=$(W $J/admin https POST "/classes/5a/members/$STUDENT/sign-in-card" ''); CARD=$(jf $J/admin.out "['code']")
  rm -f $J/wstu $J/wstu.csrf; code=$(W $J/wstu http POST /session "{\"sign_in_code\":\"$CARD\"}")
  code=$(W $J/wstu http POST /apps/wiki/open); WURL=$(jf $J/wstu.out "['url']")
  rm -f $J/wdoor; $P curl -s --max-time 60 -c $J/wdoor -b $J/wdoor -L "$WURL" -D /tmp/w-stu.head -o /tmp/w-stu.html
  check "a student opens the Wiki from DeltOS over plain HTTP and lands on its page" bash -c "[ $code = 200 ] && grep -q '<title>Wiki</title>' /tmp/w-stu.html && grep -qi \"^content-security-policy: default-src 'none'; script-src 'self'\" /tmp/w-stu.head"
  WS() { $P curl -s --max-time 60 -b $J/wdoor "$@"; }
  WA() { $P curl -s --max-time 60 --cacert $CA -b $J/wdoor2 "$@"; }
  WSW() { WS -o /tmp/w.out -w %{http_code} -H 'Origin: http://wiki.deltos.lan' -H 'Content-Type: application/json' "$@"; }
  WAW() { WA -o /tmp/w.out -w %{http_code} -H 'Origin: https://wiki.deltos.lan' -H 'Content-Type: application/json' "$@"; }
  export -f WS WA WSW WAW
  code=$(W $J/admin https POST /apps/wiki/open); WURL2=$(jf $J/admin.out "['url']")
  rm -f $J/wdoor2; $P curl -s --max-time 60 --cacert $CA -c $J/wdoor2 -b $J/wdoor2 -L "$WURL2" -o /dev/null
  check "the wiki knows the student may write but not manage, and the admin over HTTPS may manage" bash -c "WS http://wiki.deltos.lan/api/me | grep -q '\"edit\":true,\"manage\":false' && WA https://wiki.deltos.lan/api/me | grep -q '\"manage\":true'"
  check "the student writes a page, its author the name DeltOS gave" bash -c "[ \"\$(WSW -X POST -d '{\"title\":\"Plant cells\",\"body\":\"Cells have a **wall**.\"}' http://wiki.deltos.lan/api/pages)\" = 201 ] && WS http://wiki.deltos.lan/api/pages/plant-cells | python3 -c \"import json,sys; v=json.load(sys.stdin); assert v['rev']==1 and '<strong>wall</strong>' in v['html'] and v['updated_by'], v\""
  check "a save from an old version is refused, never overwriting (409)" bash -c "[ \"\$(WAW -X PUT -d '{\"title\":\"Plant cells\",\"body\":\"Teacher text\",\"base_rev\":1}' https://wiki.deltos.lan/api/pages/plant-cells)\" = 200 ] && [ \"\$(WSW -X PUT -d '{\"title\":\"Plant cells\",\"body\":\"Student text\",\"base_rev\":1}' http://wiki.deltos.lan/api/pages/plant-cells)\" = 409 ] && grep -q 'Teacher text' /tmp/w.out"
  check "search finds it" bash -c "WS 'http://wiki.deltos.lan/api/search?q=teacher' | grep -q plant-cells"
  check "the admin locks it over HTTPS and the student can no longer change it (403)" bash -c "[ \"\$(WAW -X PUT -d '{\"locked\":true}' https://wiki.deltos.lan/api/pages/plant-cells/lock)\" = 200 ] && [ \"\$(WSW -X PUT -d '{\"title\":\"Plant cells\",\"body\":\"x\",\"base_rev\":2}' http://wiki.deltos.lan/api/pages/plant-cells)\" = 403 ]"
  check "a page on another site cannot change anything (403)" bash -c "[ \"\$(WS -o /dev/null -w %{http_code} -X POST -H 'Origin: http://evil.example' -H 'Content-Type: application/json' -d '{\"title\":\"x\",\"body\":\"x\"}' http://wiki.deltos.lan/api/pages)\" = 403 ]"
  systemctl restart $WU; until_t 120 bash -c "systemctl is-active --quiet $WU && WS http://wiki.deltos.lan/api/me | grep -q edit"
  check "after the wiki restarts, every version is still there" bash -c "WS http://wiki.deltos.lan/api/pages/plant-cells/history | python3 -c \"import json,sys; v=json.load(sys.stdin)['versions']; assert [x['rev'] for x in v]==[2,1], v\""
  WPID=$(podman inspect -f '{{.State.Pid}}' deltos-wiki-wiki 2>/dev/null)
  { echo "wiki_app_rss_kib=$(ps -o rss= --ppid $WPID | awk '{s+=$1} END {print s+0}')"
    echo "wiki_unit_memory_bytes=$(systemctl show -p MemoryCurrent --value $WU)"
    echo "wiki_data_kib=$(du -sk /var/lib/deltos/apps/wiki/data 2>/dev/null | cut -f1)"
    echo "wiki_programs_kib=$(du -sk /usr/lib/deltos/apps/wiki 2>/dev/null | cut -f1)"
    echo "wiki_bundle_bytes=$(stat -c %s "$WB")"; } >> $M
  grep '^wiki_' $M | sed 's/^/# /' >> "$OUT"
  check "the wiki runs as an unprivileged user from the containers' range, with no capabilities" bash -c "[ \"\$(stat -c %u /proc/$WPID)\" -ge 2147483647 ] && grep -q '^CapEff:[[:space:]]*0000000000000000' /proc/$WPID/status"
  r=$(ACTC remove_addon '{"id":"wiki","keep_data":false}'); j=$(echo "$r" | grep -q '"job"' && JOBW "$r" 900 || echo "$r"); echo "# $j" >> "$OUT"
  check "removing the Wiki takes its unit, its image and its data" bash -c "! systemctl is-active --quiet $WU && ! podman image exists localhost/deltos/wiki/wiki:$WV && [ ! -e /usr/lib/deltos/apps/wiki ] && [ ! -e /var/lib/deltos/apps/wiki ]"
  umount /run/deltos/drives/usb3 2>/dev/null; rmdir /run/deltos/drives/usb3 2>/dev/null
fi
# Books (docs/books.md): DeltOS's own app, from a bundle built by
# system/addons/books/build.sh, signed here with a throwaway key, given a
# folder of an EPUB and an audiobook on the USB stick. Only when run.sh was
# given --books.
BB=$(ls $S/books/books-*.deltos-addon 2>/dev/null | head -1)
if [ -n "$BB" ] && [ -b "${STICK:-none}" ]; then
  BV=$(basename "$BB" .deltos-addon); BV=${BV#books-}
  $S/bin/vm_test_addon /root/vm-addon-4 /bin/busybox arm64 --sign "$BB"
  install -m 0644 /root/vm-addon-4/addon.pub /etc/deltos-vm-test/addon.pub
  systemctl restart deltos-shelld; until_t 20 test -S /run/deltos/shelld/shelld.sock >/dev/null || true; sleep 1
  mkdir -p /run/deltos/drives/usb4 && mount --bind -o ro $S/books /run/deltos/drives/usb4
  JOBW() { local id i=0 j; id=$(echo "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"]["job"])') || return 1
    while [ $i -lt "$2" ]; do j=$(SA "{\"call\":\"job\",\"job\":\"$id\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
      echo "$j" | grep -q finished_at && { echo "$j"; return 0; }; i=$((i+5)); sleep 5; done; return 1; }
  BU=deltos-addon-books-books.service
  t0=$(date +%s)
  j=$(JOBW "$(ACTC install_addon "{\"source\":\"drive-usb4/books-$BV.deltos-addon\",\"id\":\"books\",\"version\":\"$BV\",\"accept_unmeasured\":true}")" 1800); echo "# $j" >> "$OUT"
  info "install_addon of Books took $(( $(date +%s) - t0 )) s"
  check "Books installs from its signed bundle and runs" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && podman image exists localhost/deltos/books/books:$BV && systemctl is-active --quiet $BU"
  [ "$(echo "$j" | grep -c '"state":"done"')" = 1 ] || { journalctl -u $BU --no-pager | tail -60 >> "$OUT"; }
  check "its permissions join the roles: students read, teachers also curate" bash -c "[ \"\$(G $J/admin https /roles)\" = 200 ] && python3 -c \"
import json; v={r['name']:r['permissions'] for r in json.load(open('$J/admin.out'))['items']}
assert {'books.read','books.curate'} <= set(v['teacher']) and 'books.read' in v['student'] and 'books.curate' not in v['student'], v\""
  check "Books reads only books folders from drives" bash -c "[ -d /var/lib/deltos/apps/books/drives/books ] && [ ! -e /var/lib/deltos/apps/books/drives/video ]"
  # the books go on the stick, which is then opened read-only and given
  r=$(ACT mount_removable "{\"drive\":\"$SID\",\"for_backup\":true}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
  mkdir -p "/run/deltos/drives/$SID/Class library" && cp -r $S/books/library/. "/run/deltos/drives/$SID/Class library/" && sync
  r=$(ACT eject_removable "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
  r=$(ACT mount_removable "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
  r=$(ACT set_addon_folder "{\"id\":\"books\",\"drive\":\"$SID\",\"folder\":\"Class library\",\"kind\":\"video\",\"on\":true}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
  check "a folder cannot be given to Books as video" bash -c "echo '$r' | grep -q 'does not read video'"
  r=$(ACT set_addon_folder "{\"id\":\"books\",\"drive\":\"$SID\",\"folder\":\"Class library\",\"kind\":\"books\",\"on\":true}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
  check "the admin gives it the Class library folder as books, bound read-only" bash -c "echo '$r' | grep -q '\"ok\"' && findmnt -rn -o TARGET,OPTIONS | grep '/var/lib/deltos/apps/books/drives/books/' | grep -q '[ ,]ro[,]'"
  code=$(W $J/admin https POST "/classes/5a/members/$STUDENT/sign-in-card" ''); CARD=$(jf $J/admin.out "['code']")
  rm -f $J/bstu $J/bstu.csrf; code=$(W $J/bstu http POST /session "{\"sign_in_code\":\"$CARD\"}")
  code=$(W $J/bstu http POST /apps/books/open); BURL=$(jf $J/bstu.out "['url']")
  rm -f $J/bdoor; $P curl -s --max-time 60 -c $J/bdoor -b $J/bdoor -L "$BURL" -D /tmp/b-stu.head -o /tmp/b-stu.html
  check "a student opens Books from DeltOS over plain HTTP and lands on its page" bash -c "[ $code = 200 ] && grep -q '<title>Books</title>' /tmp/b-stu.html && grep -qi \"^content-security-policy: default-src 'none'; script-src 'self'\" /tmp/b-stu.head"
  BS() { $P curl -s --max-time 60 -b $J/bdoor "$@"; }
  BA() { $P curl -s --max-time 60 --cacert $CA -b $J/bdoor2 "$@"; }
  export -f BS BA
  code=$(W $J/admin https POST /apps/books/open); BURL2=$(jf $J/admin.out "['url']")
  rm -f $J/bdoor2; $P curl -s --max-time 60 --cacert $CA -c $J/bdoor2 -b $J/bdoor2 -L "$BURL2" -o /dev/null
  sleep 11
  check "the student's shelf lists the EPUB with its title and author, and the audiobook with its tracks" bash -c "BS http://books.deltos.lan/api/library | python3 -c \"
import json,sys; v=json.load(sys.stdin); b={i['id']:i for i in v['items']}
e=b['Class library/The River Year.epub']; a=b['Class library/Stories read aloud']
assert v['you']['curate'] is False and e['author']=='A. Teacher' and e['parts']==5 and a['kind']=='audio' and a['parts']==3, v\""
  check "a part of the book comes through deltd with nothing of it allowed to run" bash -c "BS -D /tmp/b-part.head -o /tmp/b-part.html 'http://books.deltos.lan/read/Class%20library%2FThe%20River%20Year.epub/EPUB/c0.xhtml' && grep -q 'Chapter 1' /tmp/b-part.html && grep -qi \"^content-security-policy: default-src 'none'; style-src\" /tmp/b-part.head && ! grep -qi '^content-security-policy:.*script-src' /tmp/b-part.head"
  check "the student hears a track by byte range through deltd (206)" bash -c "BS -o /dev/null -D /tmp/b-range.txt -H 'Range: bytes=0-99' 'http://books.deltos.lan/file/Class%20library%2FStories%20read%20aloud/Story%202.wav' && grep -q '^HTTP/1.1 206' /tmp/b-range.txt && grep -qi '^content-type: audio/wav' /tmp/b-range.txt"
  check "the student's place in the book is kept for the student only" bash -c "[ \"\$(BS -o /dev/null -w %{http_code} -X PUT -H 'Origin: http://books.deltos.lan' -H 'Content-Type: application/json' -d '{\"id\":\"Class library/The River Year.epub\",\"part\":3,\"at\":0.5}' http://books.deltos.lan/api/place)\" = 200 ] && BS http://books.deltos.lan/api/library | grep -q '\"place\":{\"at\":0.5,\"part\":3}' && ! BA https://books.deltos.lan/api/library | grep -q '\"part\":3'"
  check "a page on another site cannot change anything (403)" bash -c "[ \"\$(BS -o /dev/null -w %{http_code} -X PUT -H 'Origin: http://evil.example' -H 'Content-Type: application/json' -d '{\"id\":\"Class library/The River Year.epub\",\"part\":0,\"at\":0}' http://books.deltos.lan/api/place)\" = 403 ]"
  check "the admin over HTTPS hides the book and the student can no longer list or read it" bash -c "[ \"\$(BA -o /dev/null -w %{http_code} -X PUT -H 'Origin: https://books.deltos.lan' -H 'Content-Type: application/json' -d '{\"id\":\"Class library/The River Year.epub\",\"hidden\":true}' https://books.deltos.lan/api/hidden)\" = 200 ] && ! BS http://books.deltos.lan/api/library | grep -q 'River Year' && [ \"\$(BS -o /dev/null -w %{http_code} 'http://books.deltos.lan/read/Class%20library%2FThe%20River%20Year.epub/EPUB/c0.xhtml')\" = 404 ]"
  BA -o /dev/null -X PUT -H 'Origin: https://books.deltos.lan' -H 'Content-Type: application/json' -d '{"id":"Class library/The River Year.epub","hidden":false}' https://books.deltos.lan/api/hidden
  systemctl restart $BU; until_t 120 bash -c "systemctl is-active --quiet $BU && BS http://books.deltos.lan/api/library | grep -q River"
  check "after Books restarts, the student's place is still there" bash -c "BS http://books.deltos.lan/api/library | grep -q '\"place\":{\"at\":0.5,\"part\":3}'"
  # E-reader apps (docs/books.md section 9): an app key the student makes in Books opens /opds and nothing else
  KJ=$(BS -X POST -H 'Origin: http://books.deltos.lan' -H 'Content-Type: application/json' -d '{"label":"Class tablet"}' http://books.deltos.lan/.deltos/keys); echo "# key made: $(echo "$KJ" | sed 's/"key":"[0-9a-f]*"/"key":"…"/')" >> "$OUT"
  KEY=$(echo "$KJ" | python3 -c 'import json,sys; print(json.load(sys.stdin)["key"])' 2>/dev/null); KID=$(echo "$KJ" | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])' 2>/dev/null)
  export KEY
  check "the student makes an app key in Books, shown once and listed without it" bash -c "[ \${#KEY} = 48 ] && BS http://books.deltos.lan/.deltos/keys | grep -q 'Class tablet' && ! BS http://books.deltos.lan/.deltos/keys | grep -q \"\$KEY\""
  check "an e-reader app with the key reads the OPDS catalogue over plain HTTP, no cookie" bash -c "$P curl -s --max-time 60 -u \"deltos:\$KEY\" -D /tmp/o-feed.head -o /tmp/o-feed.xml http://books.deltos.lan/opds && grep -q '^HTTP/1.1 200' /tmp/o-feed.head && grep -qi '^content-type: application/atom+xml' /tmp/o-feed.head && grep -q 'The River Year' /tmp/o-feed.xml && grep -q 'opds-spec.org/acquisition' /tmp/o-feed.xml"
  check "and downloads the EPUB from it" bash -c "[ \"\$($P curl -s --max-time 60 -u \"deltos:\$KEY\" -o /tmp/o-book.epub -w %{http_code} 'http://books.deltos.lan/opds/file/Class%20library%2FThe%20River%20Year.epub')\" = 200 ] && [ \"\$(head -c 2 /tmp/o-book.epub)\" = PK ]"
  check "with no key or a wrong one the catalogue asks for one (401)" bash -c "$P curl -s --max-time 60 -o /dev/null -D /tmp/o-401.head http://books.deltos.lan/opds && grep -q '^HTTP/1.1 401' /tmp/o-401.head && grep -qi '^www-authenticate: Basic realm=' /tmp/o-401.head && [ \"\$($P curl -s --max-time 60 -u deltos:000000000000000000000000000000000000000000000000 -o /dev/null -w %{http_code} http://books.deltos.lan/opds)\" = 401 ]"
  check "the key opens nothing else on the add-on" bash -c "[ \"\$($P curl -s --max-time 60 -u \"deltos:\$KEY\" -o /dev/null -w %{http_code} http://books.deltos.lan/api/library)\" != 200 ]"
  check "a page on another site cannot make a key (403)" bash -c "[ \"\$(BS -o /dev/null -w %{http_code} -X POST -H 'Origin: http://evil.example' -H 'Content-Type: application/json' -d '{}' http://books.deltos.lan/.deltos/keys)\" = 403 ]"
  BS -o /dev/null -X DELETE -H 'Origin: http://books.deltos.lan' "http://books.deltos.lan/.deltos/keys/$KID"
  check "once the student ends the key, the app is asked again (401)" bash -c "[ \"\$($P curl -s --max-time 60 -u \"deltos:\$KEY\" -o /dev/null -w %{http_code} http://books.deltos.lan/opds)\" = 401 ]"
  r=$(ACT eject_removable "{\"drive\":\"$SID\"}" "$ADMIN_COOKIE" true); echo "# $r" >> "$OUT"
  sleep 11
  check "ejecting the stick takes the books off the shelf" bash -c "echo '$r' | grep -q ejected && ! BS http://books.deltos.lan/api/library | grep -q River"
  BPID=$(podman inspect -f '{{.State.Pid}}' deltos-books-books 2>/dev/null)
  { echo "books_app_rss_kib=$(ps -o rss= --ppid $BPID | awk '{s+=$1} END {print s+0}')"
    echo "books_unit_memory_bytes=$(systemctl show -p MemoryCurrent --value $BU)"
    echo "books_data_kib=$(du -sk /var/lib/deltos/apps/books/data 2>/dev/null | cut -f1)"
    echo "books_programs_kib=$(du -sk /usr/lib/deltos/apps/books 2>/dev/null | cut -f1)"
    echo "books_bundle_bytes=$(stat -c %s "$BB")"; } >> $M
  grep '^books_' $M | sed 's/^/# /' >> "$OUT"
  check "Books runs as an unprivileged user from the containers' range, with no capabilities" bash -c "[ \"\$(stat -c %u /proc/$BPID)\" -ge 2147483647 ] && grep -q '^CapEff:[[:space:]]*0000000000000000' /proc/$BPID/status"
  r=$(ACTC remove_addon '{"id":"books","keep_data":false}'); j=$(echo "$r" | grep -q '"job"' && JOBW "$r" 900 || echo "$r"); echo "# $j" >> "$OUT"
  check "removing Books takes its unit, its image and its data" bash -c "! systemctl is-active --quiet $BU && ! podman image exists localhost/deltos/books/books:$BV && [ ! -e /usr/lib/deltos/apps/books ] && [ ! -e /var/lib/deltos/apps/books ]"
  umount /run/deltos/drives/usb4 2>/dev/null; rmdir /run/deltos/drives/usb4 2>/dev/null
fi
# Files (docs/files.md): DeltOS's own app, from a bundle built by
# system/addons/files/build.sh, signed here with a throwaway key. Only when
# run.sh was given --files.
FB=$(ls $S/files/files-*.deltos-addon 2>/dev/null | head -1)
if [ -n "$FB" ]; then
  FV=$(basename "$FB" .deltos-addon); FV=${FV#files-}
  $S/bin/vm_test_addon /root/vm-addon-5 /bin/busybox arm64 --sign "$FB"
  install -m 0644 /root/vm-addon-5/addon.pub /etc/deltos-vm-test/addon.pub
  systemctl restart deltos-shelld; until_t 20 test -S /run/deltos/shelld/shelld.sock >/dev/null || true; sleep 1
  mkdir -p /run/deltos/drives/usb5 && mount --bind -o ro $S/files /run/deltos/drives/usb5
  JOBW() { local id i=0 j; id=$(echo "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"]["job"])') || return 1
    while [ $i -lt "$2" ]; do j=$(SA "{\"call\":\"job\",\"job\":\"$id\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
      echo "$j" | grep -q finished_at && { echo "$j"; return 0; }; i=$((i+5)); sleep 5; done; return 1; }
  FU=deltos-addon-files-files.service
  t0=$(date +%s)
  j=$(JOBW "$(ACTC install_addon "{\"source\":\"drive-usb5/files-$FV.deltos-addon\",\"id\":\"files\",\"version\":\"$FV\",\"accept_unmeasured\":true}")" 1800); echo "# $j" >> "$OUT"
  info "install_addon of Files took $(( $(date +%s) - t0 )) s"
  check "Files installs from its signed bundle and runs" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && podman image exists localhost/deltos/files/files:$FV && systemctl is-active --quiet $FU"
  [ "$(echo "$j" | grep -c '"state":"done"')" = 1 ] || { journalctl -u $FU --no-pager | tail -60 >> "$OUT"; }
  check "its permissions join the roles: teachers and students keep files, nobody but the admin manages" bash -c "[ \"\$(G $J/admin https /roles)\" = 200 ] && python3 -c \"
import json; v={r['name']:r['permissions'] for r in json.load(open('$J/admin.out'))['items']}
assert 'files.use' in v['teacher'] and 'files.use' in v['student'] and 'files.manage' not in v['teacher'] and 'files.manage' not in v['student'], v\""
  # the student (a new card) and the admin open it
  code=$(W $J/admin https POST "/classes/5a/members/$STUDENT/sign-in-card" ''); CARD=$(jf $J/admin.out "['code']")
  rm -f $J/fstu $J/fstu.csrf; code=$(W $J/fstu http POST /session "{\"sign_in_code\":\"$CARD\"}")
  code=$(W $J/fstu http POST /apps/files/open); FURL=$(jf $J/fstu.out "['url']")
  rm -f $J/fdoor; $P curl -s --max-time 60 -c $J/fdoor -b $J/fdoor -L "$FURL" -D /tmp/f-stu.head -o /tmp/f-stu.html
  check "a student opens Files from DeltOS over plain HTTP and lands on its page" bash -c "[ $code = 200 ] && grep -q '<title>Files</title>' /tmp/f-stu.html && grep -qi \"^content-security-policy: default-src 'none'; script-src 'self'\" /tmp/f-stu.head"
  FS() { $P curl -s --max-time 120 -b $J/fdoor "$@"; }
  FA() { $P curl -s --max-time 120 --cacert $CA -b $J/fdoor2 "$@"; }
  FSJ() { FS -o /tmp/f.out -w %{http_code} -H 'Origin: http://files.deltos.lan' -H 'Content-Type: application/json' "$@"; }
  FAJ() { FA -o /tmp/f.out -w %{http_code} -H 'Origin: https://files.deltos.lan' -H 'Content-Type: application/json' "$@"; }
  FSP() { FS -o /tmp/f.out -w %{http_code} -H 'Origin: http://files.deltos.lan' -H 'Content-Type: application/octet-stream' "$@"; }
  export -f FS FA FSJ FAJ FSP
  code=$(W $J/admin https POST /apps/files/open); FURL2=$(jf $J/admin.out "['url']")
  rm -f $J/fdoor2; $P curl -s --max-time 60 --cacert $CA -c $J/fdoor2 -b $J/fdoor2 -L "$FURL2" -o /dev/null
  check "Files knows the student may not manage, and the admin over HTTPS may" bash -c "FS http://files.deltos.lan/api/me | grep -q '\"manage\":false' && FA https://files.deltos.lan/api/me | grep -q '\"manage\":true'"
  # a 10 MiB file in two parts, as a phone sends it
  head -c 10485760 /dev/urandom > /tmp/f-big.bin; head -c 8388608 /tmp/f-big.bin > /tmp/f-p1; tail -c +8388609 /tmp/f-big.bin > /tmp/f-p2
  code=$(FSJ -X POST -d '{"parent":null,"name":"lesson video.bin","size":10485760}' http://files.deltos.lan/api/uploads); FUP=$(jf /tmp/f.out "['upload']['id']")
  c1=$(FSP -X PUT --data-binary @/tmp/f-p1 "http://files.deltos.lan/api/uploads/$FUP?at=0")
  c0=$(FSP -X PUT --data-binary @/tmp/f-p2 "http://files.deltos.lan/api/uploads/$FUP?at=0"); r0=$(jf /tmp/f.out "['received']")
  c2=$(FSP -X PUT --data-binary @/tmp/f-p2 "http://files.deltos.lan/api/uploads/$FUP?at=8388608")
  c3=$(FSJ -X POST -d '{}' "http://files.deltos.lan/api/uploads/$FUP/done"); FID=$(jf /tmp/f.out "['id']")
  check "a student puts a 10 MiB file in, in two parts through deltd; a part out of place is told where to start (409)" bash -c "[ $code = 201 ] && [ $c1 = 200 ] && [ $c0 = 409 ] && [ '$r0' = 8388608 ] && [ $c2 = 200 ] && [ $c3 = 200 ] && [ -n '$FID' ]"
  check "it comes back byte for byte, and by range" bash -c "[ \"\$(FS http://files.deltos.lan/f/$FID/x | sha256sum | cut -c1-64)\" = \"\$(sha256sum /tmp/f-big.bin | cut -c1-64)\" ] && [ \"\$(FS -H 'Range: bytes=8388608-8388623' http://files.deltos.lan/f/$FID/x | od -An -tx1 | tr -d ' \n')\" = \"\$(tail -c +8388609 /tmp/f-big.bin | head -c 16 | od -An -tx1 | tr -d ' \n')\" ]"
  check "someone else is told the file does not exist (404)" bash -c "[ \"\$(FA -o /dev/null -w %{http_code} https://files.deltos.lan/f/$FID/x)\" = 404 ] && FA https://files.deltos.lan/api/items | python3 -c \"import json,sys; assert json.load(sys.stdin)['items']==[]\""
  check "a page on another site cannot change anything (403)" bash -c "[ \"\$(FS -o /dev/null -w %{http_code} -X POST -H 'Origin: http://evil.example' -H 'Content-Type: application/json' -d '{\"parent\":null,\"name\":\"x\"}' http://files.deltos.lan/api/folders)\" = 403 ]"
  code=$(FSJ -X POST -d "{\"item\":$FID}" http://files.deltos.lan/api/links); FTOK=$(jf /tmp/f.out "['token']")
  check "a link the student makes lets the admin download the file, read-only" bash -c "[ $code = 201 ] && FA https://files.deltos.lan/api/s/$FTOK | grep -q 'lesson video.bin' && [ \"\$(FA https://files.deltos.lan/s/$FTOK/f/$FID/x | sha256sum | cut -c1-64)\" = \"\$(sha256sum /tmp/f-big.bin | cut -c1-64)\" ]"
  check "only the admin over HTTPS sees everyone's use (the student gets 403)" bash -c "[ \"\$(FS -o /dev/null -w %{http_code} http://files.deltos.lan/api/admin)\" = 403 ] && FA https://files.deltos.lan/api/admin | python3 -c \"import json,sys; v=json.load(sys.stdin); assert any(p['profile']=='$STUDENT' and p['used']==10485760 for p in v['people']) and v['disk']['reserve']>0, v\""
  check "the admin sets the student a 11 MiB limit and the student's next 2 MiB is refused before a byte is sent (507)" bash -c "[ \"\$(FAJ -X PUT -d '{\"limit\":11534336}' https://files.deltos.lan/api/admin/people/$STUDENT)\" = 200 ] && [ \"\$(FSJ -X POST -d '{\"parent\":null,\"name\":\"more.bin\",\"size\":2097152}' http://files.deltos.lan/api/uploads)\" = 507 ] && grep -q over_limit /tmp/f.out"
  systemctl restart $FU; until_t 120 bash -c "systemctl is-active --quiet $FU && FS http://files.deltos.lan/api/me | grep -q usage"
  check "after Files restarts, the file and the limit are still there" bash -c "[ \"\$(FS http://files.deltos.lan/f/$FID/x | sha256sum | cut -c1-64)\" = \"\$(sha256sum /tmp/f-big.bin | cut -c1-64)\" ] && FS http://files.deltos.lan/api/me | grep -q '\"limit\":11534336'"
  FPID=$(podman inspect -f '{{.State.Pid}}' deltos-files-files 2>/dev/null)
  { echo "files_app_rss_kib=$(ps -o rss= --ppid $FPID | awk '{s+=$1} END {print s+0}')"
    echo "files_unit_memory_bytes=$(systemctl show -p MemoryCurrent --value $FU)"
    echo "files_data_kib=$(du -sk /var/lib/deltos/apps/files/data 2>/dev/null | cut -f1)"
    echo "files_programs_kib=$(du -sk /usr/lib/deltos/apps/files 2>/dev/null | cut -f1)"
    echo "files_bundle_bytes=$(stat -c %s "$FB")"; } >> $M
  grep '^files_' $M | sed 's/^/# /' >> "$OUT"
  check "Files runs as an unprivileged user from the containers' range, with no capabilities" bash -c "[ \"\$(stat -c %u /proc/$FPID)\" -ge 2147483647 ] && grep -q '^CapEff:[[:space:]]*0000000000000000' /proc/$FPID/status"
  r=$(ACTC remove_addon '{"id":"files","keep_data":false}'); j=$(echo "$r" | grep -q '"job"' && JOBW "$r" 900 || echo "$r"); echo "# $j" >> "$OUT"
  check "removing Files takes its unit, its image and its data" bash -c "! systemctl is-active --quiet $FU && ! podman image exists localhost/deltos/files/files:$FV && [ ! -e /usr/lib/deltos/apps/files ] && [ ! -e /var/lib/deltos/apps/files ]"
  rm -f /tmp/f-big.bin /tmp/f-p1 /tmp/f-p2
  umount /run/deltos/drives/usb5 2>/dev/null; rmdir /run/deltos/drives/usb5 2>/dev/null
fi
# Messages (docs/messages.md): DeltOS's own app, from a bundle built by
# system/addons/messages/build.sh, signed here with a throwaway key. Only
# when run.sh was given --messages.
MB=$(ls $S/messages/messages-*.deltos-addon 2>/dev/null | head -1)
if [ -n "$MB" ]; then
  MV=$(basename "$MB" .deltos-addon); MV=${MV#messages-}
  $S/bin/vm_test_addon /root/vm-addon-6 /bin/busybox arm64 --sign "$MB"
  install -m 0644 /root/vm-addon-6/addon.pub /etc/deltos-vm-test/addon.pub
  systemctl restart deltos-shelld; until_t 20 test -S /run/deltos/shelld/shelld.sock >/dev/null || true; sleep 1
  mkdir -p /run/deltos/drives/usb6 && mount --bind -o ro $S/messages /run/deltos/drives/usb6
  JOBW() { local id i=0 j; id=$(echo "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"]["job"])') || return 1
    while [ $i -lt "$2" ]; do j=$(SA "{\"call\":\"job\",\"job\":\"$id\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
      echo "$j" | grep -q finished_at && { echo "$j"; return 0; }; i=$((i+5)); sleep 5; done; return 1; }
  MU=deltos-addon-messages-messages.service
  t0=$(date +%s)
  j=$(JOBW "$(ACTC install_addon "{\"source\":\"drive-usb6/messages-$MV.deltos-addon\",\"id\":\"messages\",\"version\":\"$MV\",\"accept_unmeasured\":true}")" 1800); echo "# $j" >> "$OUT"
  info "install_addon of Messages took $(( $(date +%s) - t0 )) s"
  check "Messages installs from its signed bundle and runs" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && podman image exists localhost/deltos/messages/messages:$MV && systemctl is-active --quiet $MU"
  [ "$(echo "$j" | grep -c '"state":"done"')" = 1 ] || { journalctl -u $MU --no-pager | tail -60 >> "$OUT"; }
  check "its permissions join the roles: students write, teachers write to anyone and moderate" bash -c "[ \"\$(G $J/admin https /roles)\" = 200 ] && python3 -c \"
import json; v={r['name']:r['permissions'] for r in json.load(open('$J/admin.out'))['items']}
assert 'messages.use' in v['student'] and 'messages.anyone' not in v['student'] and 'messages.moderate' not in v['student'], v
assert all(p in v['teacher'] for p in ('messages.use','messages.anyone','messages.moderate')), v\""
  # a classmate for the student, and a student of another class
  code=$(W $J/admin https POST /profiles '{"display_name":"Bea","kind":"passwordless","class_or_group":"5a","roles":[{"role":"student"}]}'); BEA=$(jf $J/admin.out "['profile_id']")
  code2=$(W $J/admin https POST /profiles '{"display_name":"Cal","kind":"passwordless","class_or_group":"6c","roles":[{"role":"student"}]}'); CAL=$(jf $J/admin.out "['profile_id']")
  check "the admin adds a classmate (5a) and a student of another class (6c)" bash -c "[ $code = 201 ] && [ $code2 = 201 ]"
  MPORT=$(python3 -c "import json; print([a for a in json.load(open('/etc/deltos/addon-routes.json'))['apps'] if a['id']=='messages'][0]['port'])")
  # deltd sends the people within 30 s of the add-on running (docs/messages.md 2.1)
  until_t 90 bash -c "curl -s --max-time 5 http://127.0.0.1:$MPORT/.deltos/directory | grep -q '\"digest\":\"[0-9a-f]\{64\}\"'"
  check "deltd sends Messages the box's people, and it holds them" bash -c "curl -s --max-time 5 http://127.0.0.1:$MPORT/.deltos/directory | grep -q '\"digest\":\"[0-9a-f]\{64\}\"'"
  check "a browser cannot reach the add-on's /.deltos/ paths through deltd" bash -c "[ \"\$($P curl -s -o /dev/null -w %{http_code} --max-time 10 http://chat.deltos.lan/.deltos/directory)\" != 200 ]"
  # Amara and Bea each sign in with a card and open Messages
  msignin() { local who=$1 jar=$2 door=$3 card url
    W $J/admin https POST "/classes/5a/members/$who/sign-in-card" '' >/dev/null; card=$(jf $J/admin.out "['code']")
    # a new card replaces the student's earlier one, which later checks use
    [ "$who" = "$STUDENT" ] && CARD=$card
    rm -f "${J:?}/${jar:?}" "${J:?}/${jar:?}.csrf"; W $J/$jar http POST /session "{\"sign_in_code\":\"$card\"}" >/dev/null
    W $J/$jar http POST /apps/messages/open >/dev/null; url=$(jf $J/$jar.out "['url']")
    rm -f "${J:?}/${door:?}"; $P curl -s --max-time 60 -c $J/$door -b $J/$door -L "$url" -D /tmp/m-$jar.head -o /tmp/m-$jar.html; }
  msignin "$STUDENT" mama mdoora
  msignin "$BEA" mbea mdoorb
  check "a student opens Messages from DeltOS over plain HTTP and lands on its page" bash -c "grep -q '<title>Messages</title>' /tmp/m-mama.html && grep -qi \"^content-security-policy: default-src 'none'; script-src 'self'\" /tmp/m-mama.head"
  MA() { $P curl -s --max-time 60 -b $J/mdoora "$@"; }
  MB_() { $P curl -s --max-time 60 -b $J/mdoorb "$@"; }
  MAJ() { MA -o /tmp/m.out -w %{http_code} -H 'Origin: http://chat.deltos.lan' -H 'Content-Type: application/json' "$@"; }
  MBJ() { MB_ -o /tmp/m.out -w %{http_code} -H 'Origin: http://chat.deltos.lan' -H 'Content-Type: application/json' "$@"; }
  export -f MA MB_ MAJ MBJ
  check "the student finds her classmate and the admin, not a student of another class" bash -c "MA http://chat.deltos.lan/api/people | python3 -c \"
import json,sys; p=[x['profile'] for x in json.load(sys.stdin)['people']]
assert '$BEA' in p and '$CAL' not in p and any(x for x in p if x not in ('$BEA','$CAL')), p\""
  check "writing to a student of another class is refused (403)" bash -c "[ \"\$(MAJ -X POST -d '{\"with\":[\"$CAL\"]}' http://chat.deltos.lan/api/conversations)\" = 403 ]"
  code=$(MAJ -X POST -d "{\"with\":[\"$BEA\"]}" http://chat.deltos.lan/api/conversations); MCONV=$(jf /tmp/m.out "['id']")
  check "the student starts a conversation with her classmate" bash -c "[ $code = 200 ] && [ -n '$MCONV' ]"
  # Bea waits for something new; Amara writes; it arrives at once
  MSEQ=$(MB_ "http://chat.deltos.lan/api/events?after=0" | python3 -c 'import json,sys; print(json.load(sys.stdin)["seq"])')
  ( t=$(date +%s%N); MB_ "http://chat.deltos.lan/api/events?after=$MSEQ" > /tmp/m-wait.json; echo $(( ($(date +%s%N) - t) / 1000000 )) > /tmp/m-wait.ms ) &
  MWAIT=$!; sleep 2
  code=$(MAJ -X POST -d '{"text":"Are you coming to the library? ✓"}' "http://chat.deltos.lan/api/conversations/$MCONV/messages"); MMSG=$(jf /tmp/m.out "['id']")
  wait $MWAIT
  check "a message waiting on /api/events arrives at once" bash -c "[ $code = 200 ] && python3 -c \"import json; v=json.load(open('/tmp/m-wait.json')); assert $MCONV in v['conversations'], v\" && [ \$(cat /tmp/m-wait.ms) -lt 10000 ]"
  info "a waiting /api/events answered in $(cat /tmp/m-wait.ms) ms"
  check "the bell: deltd counts the classmate's unread message from Messages" bash -c "[ \"\$(G $J/mbea http /notifications)\" = 200 ] && python3 -c \"
import json; a=json.load(open('$J/mbea.out'))['apps']; m=[x for x in a if x['id']=='messages'][0]
assert m['count']==1 and m['items'][0]['title']=='Amara' and m['host']=='chat.deltos.lan', a\""
  check "the classmate reads the message, word for word" bash -c "MB_ http://chat.deltos.lan/api/conversations/$MCONV | python3 -c \"import json,sys; v=json.load(sys.stdin); assert v['messages'][-1]['text']=='Are you coming to the library? ✓', v\""
  check "a student may not see reports (403)" bash -c "[ \"\$(MA -o /dev/null -w %{http_code} http://chat.deltos.lan/api/reports)\" = 403 ]"
  check "the classmate reports the message" bash -c "[ \"\$(MBJ -X POST -d '{\"reason\":\"checking\"}' http://chat.deltos.lan/api/messages/$MMSG/report)\" = 200 ]"
  code=$(W $J/admin https POST /apps/messages/open); MURL=$(jf $J/admin.out "['url']")
  rm -f "${J:?}/mdoorx"; $P curl -s --max-time 60 --cacert $CA -c $J/mdoorx -b $J/mdoorx -L "$MURL" -o /dev/null
  MX() { $P curl -s --max-time 60 --cacert $CA -b $J/mdoorx "$@"; }
  export -f MX
  check "the admin over HTTPS moderates, sees the report with what came before, and cannot read the conversation itself" bash -c "MX https://chat.deltos.lan/api/me | grep -q '\"moderate\":true' && MX https://chat.deltos.lan/api/reports | python3 -c \"
import json,sys; r=json.load(sys.stdin)['reports']; assert len(r)==1 and r[0]['message']==$MMSG and r[0]['context'][-1]['text'].startswith('Are you'), r\" && [ \"\$(MX -o /dev/null -w %{http_code} https://chat.deltos.lan/api/conversations/$MCONV)\" = 404 ]"
  MRID=$(MX https://chat.deltos.lan/api/reports | python3 -c 'import json,sys; print(json.load(sys.stdin)["reports"][0]["id"])')
  check "the admin removes it, and its words are gone for the classmate" bash -c "[ \"\$(MX -o /dev/null -w %{http_code} -X POST -H 'Origin: https://chat.deltos.lan' -H 'Content-Type: application/json' -d '{\"action\":\"remove\"}' https://chat.deltos.lan/api/reports/$MRID)\" = 200 ] && MB_ http://chat.deltos.lan/api/conversations/$MCONV | python3 -c \"import json,sys; m=json.load(sys.stdin)['messages'][-1]; assert m['removed']=='moderator' and m['text'] is None, m\""
  MAJ -X POST -d '{"text":"Kept after a restart"}' "http://chat.deltos.lan/api/conversations/$MCONV/messages" >/dev/null
  systemctl restart $MU; until_t 120 bash -c "systemctl is-active --quiet $MU && MA http://chat.deltos.lan/api/me | grep -q unread"
  check "after Messages restarts, the conversation is still there and the people come back" bash -c "MB_ http://chat.deltos.lan/api/conversations/$MCONV | grep -q 'Kept after a restart' && MA http://chat.deltos.lan/api/me | grep -q '\"ready\":true'"
  MPID=$(podman inspect -f '{{.State.Pid}}' deltos-messages-messages 2>/dev/null)
  { echo "messages_app_rss_kib=$(ps -o rss= --ppid $MPID | awk '{s+=$1} END {print s+0}')"
    echo "messages_unit_memory_bytes=$(systemctl show -p MemoryCurrent --value $MU)"
    echo "messages_data_kib=$(du -sk /var/lib/deltos/apps/messages/data 2>/dev/null | cut -f1)"
    echo "messages_programs_kib=$(du -sk /usr/lib/deltos/apps/messages 2>/dev/null | cut -f1)"
    echo "messages_bundle_bytes=$(stat -c %s "$MB")"; } >> $M
  grep '^messages_' $M | sed 's/^/# /' >> "$OUT"
  check "Messages runs as an unprivileged user from the containers' range, with no capabilities" bash -c "[ \"\$(stat -c %u /proc/$MPID)\" -ge 2147483647 ] && grep -q '^CapEff:[[:space:]]*0000000000000000' /proc/$MPID/status"
  r=$(ACTC remove_addon '{"id":"messages","keep_data":false}'); j=$(echo "$r" | grep -q '"job"' && JOBW "$r" 900 || echo "$r"); echo "# $j" >> "$OUT"
  # under emulation the answer can come back before shelld has finished taking it away
  until_t 600 bash -c "! systemctl is-active --quiet $MU && [ ! -e /usr/lib/deltos/apps/messages ] && [ ! -e /var/lib/deltos/apps/messages ]" || true
  check "removing Messages takes its unit, its image and its data" bash -c "! systemctl is-active --quiet $MU && ! podman image exists localhost/deltos/messages/messages:$MV && [ ! -e /usr/lib/deltos/apps/messages ] && [ ! -e /var/lib/deltos/apps/messages ]"
  rm -f /tmp/m-wait.json /tmp/m-wait.ms /tmp/m.out
  umount /run/deltos/drives/usb6 2>/dev/null; rmdir /run/deltos/drives/usb6 2>/dev/null
fi
# Email (docs/mail.md): DeltOS's own app, from a bundle built by
# system/addons/mail/build.sh, signed here with a throwaway key. Only when
# run.sh was given --mail.
EB=$(ls $S/mail/mail-*.deltos-addon 2>/dev/null | head -1)
if [ -n "$EB" ]; then
  EV=$(basename "$EB" .deltos-addon); EV=${EV#mail-}
  $S/bin/vm_test_addon /root/vm-addon-7 /bin/busybox arm64 --sign "$EB"
  install -m 0644 /root/vm-addon-7/addon.pub /etc/deltos-vm-test/addon.pub
  systemctl restart deltos-shelld; until_t 20 test -S /run/deltos/shelld/shelld.sock >/dev/null || true; sleep 1
  mkdir -p /run/deltos/drives/usb7 && mount --bind -o ro $S/mail /run/deltos/drives/usb7
  JOBW() { local id i=0 j; id=$(echo "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin)["ok"]["job"])') || return 1
    while [ $i -lt "$2" ]; do j=$(SA "{\"call\":\"job\",\"job\":\"$id\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
      echo "$j" | grep -q finished_at && { echo "$j"; return 0; }; i=$((i+5)); sleep 5; done; return 1; }
  EU=deltos-addon-mail-mail.service
  t0=$(date +%s)
  j=$(JOBW "$(ACTC install_addon "{\"source\":\"drive-usb7/mail-$EV.deltos-addon\",\"id\":\"mail\",\"version\":\"$EV\",\"accept_unmeasured\":true}")" 1800); echo "# $j" >> "$OUT"
  info "install_addon of Email took $(( $(date +%s) - t0 )) s"
  check "Email installs from its signed bundle and runs" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && podman image exists localhost/deltos/mail/mail:$EV && systemctl is-active --quiet $EU"
  [ "$(echo "$j" | grep -c '"state":"done"')" = 1 ] || { journalctl -u $EU --no-pager | tail -60 >> "$OUT"; }
  check "Email's permissions join the roles: students write, teachers write to anyone and moderate" bash -c "[ \"\$(G $J/admin https /roles)\" = 200 ] && python3 -c \"
import json; v={r['name']:r['permissions'] for r in json.load(open('$J/admin.out'))['items']}
assert 'mail.use' in v['student'] and 'mail.anyone' not in v['student'] and 'mail.moderate' not in v['student'], v
assert all(p in v['teacher'] for p in ('mail.use','mail.anyone','mail.moderate')), v\""
  # a classmate for the student, and a student of another class
  code=$(W $J/admin https POST /profiles '{"display_name":"Dina","kind":"passwordless","class_or_group":"5a","roles":[{"role":"student"}]}'); DINA=$(jf $J/admin.out "['profile_id']")
  code2=$(W $J/admin https POST /profiles '{"display_name":"Eko","kind":"passwordless","class_or_group":"6c","roles":[{"role":"student"}]}'); EKO=$(jf $J/admin.out "['profile_id']")
  check "the admin adds a classmate (5a) and a student of another class (6c) for Email" bash -c "[ $code = 201 ] && [ $code2 = 201 ]"
  EPORT=$(python3 -c "import json; print([a for a in json.load(open('/etc/deltos/addon-routes.json'))['apps'] if a['id']=='mail'][0]['port'])")
  until_t 90 bash -c "curl -s --max-time 5 http://127.0.0.1:$EPORT/.deltos/directory | grep -q '\"digest\":\"[0-9a-f]\{64\}\"'"
  check "deltd sends Email the box's people, and it holds them" bash -c "curl -s --max-time 5 http://127.0.0.1:$EPORT/.deltos/directory | grep -q '\"digest\":\"[0-9a-f]\{64\}\"'"
  check "a browser cannot reach Email's /.deltos/ paths through deltd" bash -c "[ \"\$($P curl -s -o /dev/null -w %{http_code} --max-time 10 http://mail.deltos.lan/.deltos/directory)\" != 200 ]"
  esignin() { local who=$1 jar=$2 door=$3 card url
    W $J/admin https POST "/classes/5a/members/$who/sign-in-card" '' >/dev/null; card=$(jf $J/admin.out "['code']")
    # a new card replaces the student's earlier one, which later checks use
    [ "$who" = "$STUDENT" ] && CARD=$card
    rm -f "${J:?}/${jar:?}" "${J:?}/${jar:?}.csrf"; W $J/$jar http POST /session "{\"sign_in_code\":\"$card\"}" >/dev/null
    W $J/$jar http POST /apps/mail/open >/dev/null; url=$(jf $J/$jar.out "['url']")
    rm -f "${J:?}/${door:?}"; $P curl -s --max-time 60 -c $J/$door -b $J/$door -L "$url" -D /tmp/e-$jar.head -o /tmp/e-$jar.html; }
  esignin "$STUDENT" eama edoora
  esignin "$DINA" edina edoorb
  check "a student opens Email from DeltOS over plain HTTP and lands on its page" bash -c "grep -q '<title>Email</title>' /tmp/e-eama.html && grep -qi \"^content-security-policy: default-src 'none'; script-src 'self'\" /tmp/e-eama.head"
  EA() { $P curl -s --max-time 60 -b $J/edoora "$@"; }
  EB_() { $P curl -s --max-time 60 -b $J/edoorb "$@"; }
  EAJ() { EA -o /tmp/e.out -w %{http_code} -H 'Origin: http://mail.deltos.lan' -H 'Content-Type: application/json' "$@"; }
  EBJ() { EB_ -o /tmp/e.out -w %{http_code} -H 'Origin: http://mail.deltos.lan' -H 'Content-Type: application/json' "$@"; }
  export -f EA EB_ EAJ EBJ
  check "the student may write to her classmate and the admin, not to a student of another class" bash -c "EA http://mail.deltos.lan/api/people | python3 -c \"
import json,sys; v=json.load(sys.stdin); p=[x['profile'] for x in v['people']]
assert '$DINA' in p and '$EKO' not in p and v['classes']==[], v\""
  code=$(EAJ -X POST -d "{\"to\":[\"$EKO\"],\"subject\":\"hi\"}" http://mail.deltos.lan/api/drafts); ED=$(jf /tmp/e.out "['id']")
  check "sending to a student of another class is refused (403)" bash -c "[ \"\$(EAJ -X POST http://mail.deltos.lan/api/drafts/$ED/send)\" = 403 ] && [ \"\$(EAJ -X DELETE http://mail.deltos.lan/api/drafts/$ED)\" = 200 ]"
  # a letter with a file, as the page sends it
  head -c 300000 /dev/urandom > /tmp/e-file.bin
  code=$(EAJ -X POST -d "{\"to\":[\"$DINA\"],\"subject\":\"Our river project ✓\",\"body\":\"Here are my notes.\"}" http://mail.deltos.lan/api/drafts); ED=$(jf /tmp/e.out "['id']")
  code2=$(EA -o /tmp/e.out -w %{http_code} -H 'Origin: http://mail.deltos.lan' -H 'Content-Type: application/octet-stream' --data-binary @/tmp/e-file.bin "http://mail.deltos.lan/api/drafts/$ED/files?name=river%20notes.bin")
  ESEQ=$(EB_ "http://mail.deltos.lan/api/events?after=0" | python3 -c 'import json,sys; print(json.load(sys.stdin)["seq"])')
  ( t=$(date +%s%N); EB_ "http://mail.deltos.lan/api/events?after=$ESEQ" > /tmp/e-wait.json; echo $(( ($(date +%s%N) - t) / 1000000 )) > /tmp/e-wait.ms ) &
  EWAIT=$!; sleep 2
  code3=$(EAJ -X POST http://mail.deltos.lan/api/drafts/$ED/send); EL=$(jf /tmp/e.out "['id']")
  wait $EWAIT
  check "the student sends her classmate a letter with a 300 KB file, and it arrives at once" bash -c "[ $code = 200 ] && [ $code2 = 200 ] && [ $code3 = 200 ] && python3 -c \"import json; assert json.load(open('/tmp/e-wait.json'))['changed']\" && [ \$(cat /tmp/e-wait.ms) -lt 10000 ]"
  info "a waiting Email /api/events answered in $(cat /tmp/e-wait.ms) ms"
  check "the bell: deltd counts the unread letter from Email" bash -c "[ \"\$(G $J/edina http /notifications)\" = 200 ] && python3 -c \"
import json; a=json.load(open('$J/edina.out'))['apps']; m=[x for x in a if x['id']=='mail'][0]
assert m['count']==1 and m['items'][0]['title']=='Amara' and m['items'][0]['body']=='Our river project ✓' and m['host']=='mail.deltos.lan', a\""
  check "the classmate reads the letter, word for word, and its file comes back whole" bash -c "EB_ http://mail.deltos.lan/api/mail/$EL | python3 -c \"import json,sys; v=json.load(sys.stdin); assert v['body']=='Here are my notes.' and v['files'][0]['name']=='river notes.bin', v\" && EB_ -o /tmp/e-back.bin http://mail.deltos.lan/api/mail/$EL/files/1 && cmp -s /tmp/e-file.bin /tmp/e-back.bin"
  check "a student may not write to a whole class (403)" bash -c "[ \"\$(EAJ -X POST -d '{\"to\":[\"class:5a\"],\"subject\":\"x\"}' http://mail.deltos.lan/api/drafts)\" = 200 ] && [ \"\$(EAJ -X POST http://mail.deltos.lan/api/drafts/\$(python3 -c \"import json; print(json.load(open('/tmp/e.out'))['id'])\")/send)\" = 403 ]"
  code=$(W $J/admin https POST /apps/mail/open); EURL=$(jf $J/admin.out "['url']")
  rm -f "${J:?}/edoorx"; $P curl -s --max-time 60 --cacert $CA -c $J/edoorx -b $J/edoorx -L "$EURL" -o /dev/null
  EX() { $P curl -s --max-time 60 --cacert $CA -b $J/edoorx "$@"; }
  EXJ() { EX -o /tmp/e.out -w %{http_code} -H 'Origin: https://mail.deltos.lan' -H 'Content-Type: application/json' "$@"; }
  export -f EX EXJ
  code=$(EXJ -X POST -d '{"to":["class:5a"],"subject":"Trip forms","body":"By Friday, please."}' https://mail.deltos.lan/api/drafts); ED=$(jf /tmp/e.out "['id']")
  check "the admin writes to class 5a, and both students get it" bash -c "[ \"\$(EXJ -X POST https://mail.deltos.lan/api/drafts/$ED/send)\" = 200 ] && EA 'http://mail.deltos.lan/api/mail?folder=inbox' | grep -q 'Trip forms' && EB_ 'http://mail.deltos.lan/api/mail?folder=inbox' | python3 -c \"import json,sys; l=json.load(sys.stdin)['letters']; assert l[0]['subject']=='Trip forms' and l[0]['to']==['Class 5a'], l\""
  check "the classmate reports the letter" bash -c "[ \"\$(EBJ -X POST -d '{\"reason\":\"checking\"}' http://mail.deltos.lan/api/mail/$EL/report)\" = 200 ]"
  check "the admin over HTTPS sees that one letter, and cannot open it in anyone's mailbox" bash -c "EX https://mail.deltos.lan/api/reports | python3 -c \"
import json,sys; r=json.load(sys.stdin)['reports']; assert len(r)==1 and r[0]['letter']==$EL and r[0]['files']==['river notes.bin'], r\" && [ \"\$(EX -o /dev/null -w %{http_code} https://mail.deltos.lan/api/mail/$EL)\" = 404 ]"
  ERID=$(EX https://mail.deltos.lan/api/reports | python3 -c 'import json,sys; print(json.load(sys.stdin)["reports"][0]["id"])')
  check "the admin removes it: gone from the classmate's mailbox, the sender's copy marked" bash -c "[ \"\$(EXJ -X POST -d '{\"action\":\"remove\"}' https://mail.deltos.lan/api/reports/$ERID)\" = 200 ] && [ \"\$(EB_ -o /dev/null -w %{http_code} http://mail.deltos.lan/api/mail/$EL)\" = 404 ] && EA http://mail.deltos.lan/api/mail/$EL | grep -q '\"removed\":\"moderator\"'"
  systemctl restart $EU; until_t 120 bash -c "systemctl is-active --quiet $EU && EA http://mail.deltos.lan/api/me | grep -q unread"
  check "after Email restarts, the letters are still there and the people come back" bash -c "EB_ 'http://mail.deltos.lan/api/mail?folder=inbox' | grep -q 'Trip forms' && EA http://mail.deltos.lan/api/me | grep -q '\"ready\":true'"
  EPID=$(podman inspect -f '{{.State.Pid}}' deltos-mail-mail 2>/dev/null)
  { echo "mail_app_rss_kib=$(ps -o rss= --ppid $EPID | awk '{s+=$1} END {print s+0}')"
    echo "mail_unit_memory_bytes=$(systemctl show -p MemoryCurrent --value $EU)"
    echo "mail_data_kib=$(du -sk /var/lib/deltos/apps/mail/data 2>/dev/null | cut -f1)"
    echo "mail_programs_kib=$(du -sk /usr/lib/deltos/apps/mail 2>/dev/null | cut -f1)"
    echo "mail_bundle_bytes=$(stat -c %s "$EB")"; } >> $M
  grep '^mail_' $M | sed 's/^/# /' >> "$OUT"
  check "Email runs as an unprivileged user from the containers' range, with no capabilities" bash -c "[ \"\$(stat -c %u /proc/$EPID)\" -ge 2147483647 ] && grep -q '^CapEff:[[:space:]]*0000000000000000' /proc/$EPID/status"
  check "Email has no network but its loopback port: nothing listens for SMTP" bash -c "! ss -ltn | grep -qE ':(25|465|587)[[:space:]]'"
  r=$(ACTC remove_addon '{"id":"mail","keep_data":false}'); j=$(echo "$r" | grep -q '"job"' && JOBW "$r" 900 || echo "$r"); echo "# $j" >> "$OUT"
  until_t 600 bash -c "! systemctl is-active --quiet $EU && [ ! -e /usr/lib/deltos/apps/mail ] && [ ! -e /var/lib/deltos/apps/mail ]" || true
  check "removing Email takes its unit, its image and its data" bash -c "! systemctl is-active --quiet $EU && ! podman image exists localhost/deltos/mail/mail:$EV && [ ! -e /usr/lib/deltos/apps/mail ] && [ ! -e /var/lib/deltos/apps/mail ]"
  umount /run/deltos/drives/usb7 2>/dev/null; rmdir /run/deltos/drives/usb7 2>/dev/null
fi
r=$(ACTC remove_addon '{"id":"platform","keep_data":false}'); j=$(echo "$r" | grep -q '"job"' && JOBL "$r" || echo "$r"); echo "# $j" >> "$OUT"
check "its permission leaves the role editor's list and every role with it" bash -c "[ \"\$(G $J/admin https /roles)\" = 200 ] && ! grep -q vmweb.use $J/admin.out"
check "and then the platform add-on" bash -c "[ ! -e /usr/lib/deltos/apps/platform ]"
rm -f /run/deltos/drives/usb1/*.deltos-addon*
# System updates (docs/shelld.md section 3.5): the box's own ARM64 programs,
# signed with a throwaway update key, applied beside the running release and
# rolled back, the real services restarting onto each
"$S/bin/deltos-make-update" --new-key /etc/deltos-vm-test/update.key /etc/deltos-vm-test/update.pub
echo "same programs, new number" > /root/notes.txt
"$S/bin/deltos-make-update" --bin-dir "$S/bin" --version 0.2.0 --notes-file /root/notes.txt --key /etc/deltos-vm-test/update.key -o /run/deltos/drives/usb1/deltos-0.2.0.deltos-update >> "$OUT"
check "install.sh laid the programs out as release 0.1.0, bin a link to it" bash -c "[ \"\$(readlink /usr/lib/deltos/bin)\" = releases/0.1.0/bin ]"
r=$(SA "{\"call\":\"list\",\"listing\":\"updates\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}"); echo "# $r" >> "$OUT"
check "a box with no update key lists the update as not signed and reads nothing in it" python3 -c "
import json,sys; o=json.loads(sys.argv[1])['ok']; u=o['updates'][0]
assert o['current']=='0.1.0' and not u['signed'] and 'version' not in u, o" "$r"
echo "DELTOS_SHELLD_KEY_ARGS=--pack-key /etc/deltos-vm-test/pack.pub --update-key /etc/deltos-vm-test/update.pub" > /usr/lib/deltos/shelld.env
systemctl restart deltos-shelld; until_t 20 test -S /run/deltos/shelld/shelld.sock >/dev/null || true; sleep 1
r=$(SA "{\"call\":\"list\",\"listing\":\"updates\",\"session\":\"$ADMIN_COOKIE\",\"over_https\":true}")
check "with the key, the update is signed, newer, with its notes" python3 -c "
import json,sys; u=json.loads(sys.argv[1])['ok']['updates'][0]
assert u['signed'] and u['newer'] and u['version']=='0.2.0' and u['notes']=='same programs, new number', u" "$r"
started() { [ "$(systemctl show -p ActiveEnterTimestamp --timestamp=unix --value "$1" | tr -d @)" -ge "$2" ] && systemctl is-active --quiet "$1"; }
export -f started
t0=$(date +%s)
j=$(JOB "$(ACTC apply_update '{"source":"drive-usb1/deltos-0.2.0.deltos-update"}')"); echo "# $j" >> "$OUT"
info "apply_update of $(du -h /run/deltos/drives/usb1/deltos-0.2.0.deltos-update | cut -f1) took $(( $(date +%s) - t0 )) s"
check "the admin applies the update through shelld (a job, the password asked again)" bash -c "echo '$j' | grep -q '\"state\":\"done\"' && [ \"\$(readlink /usr/lib/deltos/bin)\" = releases/0.2.0/bin ] && [ \"\$(readlink /usr/lib/deltos/releases/previous)\" = 0.1.0 ]"
check "the new release's programs and folders are root's, open to the services, not set-user-id" bash -c "[ \"\$(stat -c '%a %U' /usr/lib/deltos/releases/0.2.0 /usr/lib/deltos/releases/0.2.0/bin /usr/lib/deltos/releases/0.2.0/bin/deltd | sort -u)\" = '755 root' ]"
if until_t 60 bash -c "started deltos-identityd.service $t0 && started deltos-deltd.service $t0 && started deltos-shelld.service $t0 && test -S /run/deltos/shelld/shelld.sock"; then ok "identityd, deltd and shelld restart onto the new release"; else bad "identityd, deltd and shelld restart onto the new release"; fi
if until_t 30 bash -c "[ \"\$(G $J/admin https /packs)\" = 200 ]"; then ok "the admin's secure sign-in still works after the update"; else bad "the admin's secure sign-in still works after the update"; fi
sleep 1; t0=$(date +%s)
r=$(ACTC roll_back_update '{}'); echo "# $r" >> "$OUT"
check "rolling back puts the kept release back" bash -c "echo '$r' | grep -q '\"version\":\"0.1.0\"' && [ \"\$(readlink /usr/lib/deltos/bin)\" = releases/0.1.0/bin ]"
if until_t 60 bash -c "started deltos-deltd.service $t0 && started deltos-shelld.service $t0 && test -S /run/deltos/shelld/shelld.sock"; then ok "and the services restart onto it"; else bad "and the services restart onto it"; fi
sleep 1
rm -f /usr/lib/deltos/shelld.env; systemctl restart deltos-shelld; sleep 1
umount /run/deltos/drives/usb1
L=/var/lib/deltos/shelld/actions.log
check "the action log names the admin, with every result, and holds no secret" bash -c "grep -q '\"action\":\"approve_name\".*\"result\":\"ok\"' $L && grep -q '\"result\":\"not_signed_in\"' $L && grep -q '\"action\":\"start_backup\".*\"result\":\"ok\"' $L && ! grep -q -e '$ADMIN_PW' -e 'vm shelld backup passphrase' $L && [ \"\$(stat -c '%a %U' $L)\" = '640 root' ]"
code=$(W $J/phone http POST /session "{\"sign_in_code\":\"$CARD\"}")
check "the student signs in on the phone with the card, over plain HTTP" bash -c "[ $code = 200 ] && [ \"\$(jf $J/phone.out \"['secure']\")\" = False ]"
check "the phone is remembered (delt_device)" grep -q 'delt_device' $J/phone
check "box API answers the signed-in phone (200)" test "$(G $J/phone http /status)" = 200
check "search across packs finds the page" bash -c "[ \"\$(G $J/phone http '/search?q=evaporation')\" = 200 ] && grep -q 'Water cycle' $J/phone.out"
G $J/phone http /packs >/dev/null; PUUID=$(jf $J/phone.out "['items'][0]['archive_uuid']")
G $J/phone http "/packs/$PUUID" >/dev/null; PHOST=$(jf $J/phone.out "['pack_hostname']")
info "phone's pack hostname: $PHOST"
v=$($C -L http://$PHOST/); [ "$v" = 200 ] || info "pack hostname answered $v: $($P curl -sS -o /dev/null --max-time 5 -L http://$PHOST/ 2>&1 | head -2)"; check "the phone reads a page on its own pack hostname" test "$v" = 200
check "the tap-your-name list is refused to the phone" test "$(G $J/phone http /sign-in/profiles)" = 403
check "the tap-your-name list answers the box's own screen" bash -c "[ \"\$(curl -s -o /dev/null -w %{http_code} --max-time 10 --cacert $CA --resolve home.deltos.lan:443:127.0.0.1 https://home.deltos.lan/api/v1/sign-in/profiles)\" = 200 ]"
check "a write from another site is rejected" bash -c "[ \"\$($P curl -s -o /dev/null -w %{http_code} --max-time 10 -b $J/phone -X DELETE -H 'Origin: http://evil.example' http://home.deltos.lan/api/v1/session)\" = 403 ]"
check "the phone signs out" test "$(W $J/phone http DELETE /session '')" = 200
sleep 1
check "after sign-out the phone's pack hostname is shut" bash -c "[ \"\$($C -L http://$PHOST/)\" != 200 ]"
check "after sign-out the API refuses the phone (401)" test "$(G $J/phone http /status)" = 401
rm -f $J/phone.csrf
check "the remembered phone starts a new session without the card" test "$(W $J/phone http POST /session '')" = 200

# --- the learning half, against the real packs -------------------------------
# The learning half (personal data, reading, Classroom, progress, export,
# admin from the WebOS), from the phone, in Python: learning-flow.py.
LF() { local t=/tmp/lf-$1.txt
  $P python3 $S/system/tests/vm/learning-flow.py $CA "$ADMIN_PW" /root/learning-state.json "$@" > $t 2>&1
  tee -a "$OUT" < $t > /dev/console
  FAILS=$((FAILS + $(grep -c "^not ok" $t)))
  grep -q "^# learning-flow" $t || bad "learning-flow $1 ran to its end"; }
LF flow

# --- what the WebOS costs the box (docs/webos.md §5), from the phone ---------
t=/tmp/webos-load.txt
$P python3 $S/system/tests/vm/webos-load.py "$(pid deltos-deltd)" "$M" > $t 2>&1
tee -a "$OUT" < $t > /dev/console
FAILS=$((FAILS + $(grep -c "^not ok" $t)))
grep -q "^# webos-load" $t || bad "webos-load ran to its end"

# --- the box joins a school's Wi-Fi for its internet (plan §3.3) -------------
# The school: its own access point (WPA2) and DHCP/DNS on wlan3, in a
# namespace of its own. The box joins on wlan2, beside its hotspot on wlan0.
ip netns add school
iw phy phy3 set netns name school
SCH="ip netns exec school"
$SCH ip link set lo up
$SCH ip addr add 192.168.77.1/24 dev wlan3
cat > /tmp/school-ap.conf <<'W'
interface=wlan3
driver=nl80211
ssid=VM School
hw_mode=g
channel=1
wpa=2
wpa_key_mgmt=WPA-PSK
rsn_pairwise=CCMP
wpa_passphrase=vm school wifi 8
W
$SCH /usr/sbin/hostapd -B -P /run/school-ap.pid /tmp/school-ap.conf >/dev/null
$SCH dnsmasq --no-resolv --no-hosts --interface=wlan3 --bind-interfaces --dhcp-range=192.168.77.50,192.168.77.99,255.255.255.0 \
  --dhcp-option=option:router,192.168.77.1 --address=/school.example/1.2.3.4 --address=/printer.school.example/192.168.77.5 --pid-file=/run/school-dns.pid \
  --dhcp-leasefile=/run/school.leases
sleep 2
W1() { $P python3 $S/system/tests/vm/wifi-uplink.py $CA "$ADMIN_PW" "$1" > /tmp/wifi-$1.txt 2>&1
  tee -a "$OUT" < /tmp/wifi-$1.txt > /dev/console
  FAILS=$((FAILS + $(grep -c "^not ok" /tmp/wifi-$1.txt)))
  grep -q "^# wifi-uplink $1" /tmp/wifi-$1.txt || bad "wifi-uplink $1 ran to its end"; }
W1 join
check "the joined network's password is in a root-only file" bash -c "[ \"\$(stat -c %a /run/deltos/network/wpa_supplicant.conf)\" = 600 ] && grep -q 'psk=\"vm school wifi 8\"' /run/deltos/network/wpa_supplicant.conf"
if until_t 60 systemctl is-active --quiet deltos-wifi-uplink.service; then ok "the watcher started the Wi-Fi client"; else bad "the watcher started the Wi-Fi client"; fi
if until_t 90 bash -c "ip -4 addr show dev wlan2 | grep -q 'inet 192.168.77.'"; then ok "the box got an address from the school's network"; else bad "the box got an address from the school's network ($(journalctl -b -u deltos-wifi-uplink -u deltos-wifi-dhcp --no-pager | tail -n 8 | tr '\n' '|'))"; fi
check "the school's network is a way out, after the cable (metric 600)" bash -c "ip -4 route show default | grep -q 'via 192.168.77.1 dev wlan2.*metric 600'"
check "the school's resolvers are handed to the box's DNS" grep -q 'nameserver 192.168.77.1' /run/deltos/network/uplink-resolv.conf
# an outside name (a public address; dnsmasq counts the documentation
# ranges such as 203.0.113.0/24 as private) comes through;
# a name answered with a private address does not (dnsmasq's rebind guard)
if until_t 30 bash -c "$P dig +short +time=2 @10.42.0.1 school.example | grep -qx 1.2.3.4"; then ok "a phone on the box's Wi-Fi resolves an outside name through the school's DNS"; else bad "a phone on the box's Wi-Fi resolves an outside name through the school's DNS"; fi
check "an outside name that answers with a private address is refused (rebind guard)" bash -c "[ -z \"\$($P dig +short +time=2 @10.42.0.1 printer.school.example)\" ]"
check "box names still answer from the box" bash -c "$P dig +short @10.42.0.1 home.deltos.lan | grep -qx 10.42.0.1"
check "the hotspot kept running beside it (the phone is still on)" bash -c "$P iw dev wlan1 link | grep -q 'SSID: DeltOS VM Test'"
W1 state
W1 leave
if until_t 30 bash -c "! systemctl is-active --quiet deltos-wifi-uplink.service"; then ok "leaving stops the Wi-Fi client"; else bad "leaving stops the Wi-Fi client"; fi
check "leaving forgets the password and takes the address and route back" bash -c "[ ! -e /run/deltos/network/wpa_supplicant.conf ] && ! ip -4 addr show dev wlan2 | grep -q 192.168.77. && ! ip -4 route show default | grep -q wlan2"
if until_t 30 bash -c "[ \"\$($P dig +short +time=2 @10.42.0.1 school.example)\" = '' ]"; then ok "with no uplink, outside names are 'no such name' again"; else bad "with no uplink, outside names are 'no such name' again"; fi
$SCH kill "$(cat /run/school-ap.pid)" "$(cat /run/school-dns.pid)" 2>/dev/null || true

v=$($C http://connectivitycheck.gstatic.com/generate_204); [ "$v" = 204 ] || info "Android check answered $v: $($P curl -sS -o /dev/null --max-time 5 http://connectivitycheck.gstatic.com/generate_204 2>&1 | head -2); $($P getent hosts connectivitycheck.gstatic.com)"; check "Android's check is answered 'internet works' (204)" test "$v" = 204
check "Apple's check is answered 'Success'" bash -c "$P curl -s --max-time 5 http://captive.apple.com/hotspot-detect.html | grep -q Success"
v=$($C -H 'Host: evil.example' http://10.42.0.1/); [ "$v" = 404 ] || info "evil.example answered $v: $($P curl -sS -o /dev/null --max-time 5 -H 'Host: evil.example' http://10.42.0.1/ 2>&1 | head -2)"; check "a name deltd does not serve is refused" test "$v" = 404
check "nothing from the hotspot is forwarded while sharing is off" bash -c "! $P ping -c1 -W2 10.0.2.2"
check "no DNS query is logged" bash -c "! journalctl -b -u deltos-dnsmasq --no-pager | grep -q 'query\['"

# --- self-healing (Track E §23.5) -----------------------------------------
old=$(pid deltos-dnsmasq); kill -9 "$old"
if until_t 30 bash -c "p=\$(systemctl show -p MainPID --value deltos-dnsmasq); [ \"\$p\" != 0 ] && [ \"\$p\" != $old ] && systemctl is-active --quiet deltos-dnsmasq"; then ok "dnsmasq is restarted after a crash"; else bad "dnsmasq is restarted after a crash"; fi
# under emulation dnsmasq takes a few seconds after "active" before it answers
if until_t 20 bash -c "[ \"\$($P dig +short +time=1 +tries=1 @10.42.0.1 home.deltos.lan)\" = 10.42.0.1 ]"; then ok "names still resolve after the restart"; else bad "names still resolve after the restart"; fi
old=$(pid deltos-hostapd); kill -9 "$old"
if until_t 30 bash -c "p=\$(systemctl show -p MainPID --value deltos-hostapd); [ \"\$p\" != 0 ] && [ \"\$p\" != $old ]"; then ok "hostapd is restarted after a crash"; else bad "hostapd is restarted after a crash"; fi
if until_t 60 joined; then ok "the phone rejoins after the radio restarts"; else bad "the phone rejoins after the radio restarts"; fi
old=$(pid deltos-deltd); kill -9 "$old"
if until_t 30 bash -c "[ \"\$(G $J/phone http /status)\" = 200 ]"; then ok "deltd is restarted after a crash, the phone still signed in"; else bad "deltd is restarted after a crash"; fi
old=$(pid deltos-identityd); kill -9 "$old"
if until_t 30 bash -c "p=\$(systemctl show -p MainPID --value deltos-identityd); [ \"\$p\" != 0 ] && [ \"\$p\" != $old ] && systemctl is-active --quiet deltos-identityd"; then ok "identityd is restarted after a crash"; else bad "identityd is restarted after a crash"; fi
sleep 6
check "sessions survive an identityd restart (they are in the register)" test "$(G $J/phone http /status)" = 200
# deltd was restarted above: personal data lasts, finished exports do not
LF after-restart

# --- a frozen service is healed, damaged data is not restarted on (Track E §23.5)
# Frozen: stopped, not killed, so it exits nothing. Its watchdog (60 s) stops
# being fed and systemd kills and restarts it.
old=$(pid deltos-deltd); kill -STOP "$old"
if until_t 200 bash -c "p=\$(systemctl show -p MainPID --value deltos-deltd); [ \"\$p\" != 0 ] && [ \"\$p\" != $old ] && [ \"\$(G $J/phone http /status)\" = 200 ]"; then ok "a frozen deltd is killed by its watchdog and restarted, the phone still signed in"; else bad "a frozen deltd is killed by its watchdog and restarted ($(systemctl show -p ActiveState,SubState,Result deltos-deltd | tr '\n' ' '))"; fi
check "systemd says deltd's watchdog fired" bash -c "journalctl -b -u deltos-deltd --no-pager | grep -q 'Watchdog timeout'"
old=$(pid deltos-identityd); kill -STOP "$old"
if until_t 200 bash -c "p=\$(systemctl show -p MainPID --value deltos-identityd); [ \"\$p\" != 0 ] && [ \"\$p\" != $old ] && systemctl is-active --quiet deltos-identityd"; then ok "a frozen identityd is killed by its watchdog and restarted"; else bad "a frozen identityd is killed by its watchdog and restarted"; fi
old=$(pid deltos-shelld); kill -STOP "$old"
if until_t 200 bash -c "p=\$(systemctl show -p MainPID --value deltos-shelld); [ \"\$p\" != 0 ] && [ \"\$p\" != $old ] && systemctl is-active --quiet deltos-shelld"; then ok "a frozen shelld is killed by its watchdog and restarted"; else bad "a frozen shelld is killed by its watchdog and restarted"; fi
until_t 30 bash -c "[ \"\$(G $J/phone http /status)\" = 200 ]"
# Damaged personal data: deltd keeps serving without it and says so.
systemctl stop deltos-deltd
# the whole set (a stopped service may leave committed writes in its WAL),
# files only: copying "dir/." would also give the folder root's owner
mkdir -p /root/good-personal && cp -a /var/lib/deltos/deltd/personal.sqlite* /root/good-personal/
rm -f /var/lib/deltos/deltd/personal.sqlite-wal /var/lib/deltos/deltd/personal.sqlite-shm
python3 -c "import sys; f=open(sys.argv[1],'r+b'); f.seek(0); f.write(b'\x42'*4096)" /var/lib/deltos/deltd/personal.sqlite
systemctl start deltos-deltd
if until_t 60 bash -c "[ \"\$(G $J/phone http /status)\" = 200 ] && grep -q '\"damaged_data\":\[\"personal\"\]' $J/phone.out"; then ok "with damaged personal data deltd still serves, and /status says what is damaged"; else bad "with damaged personal data deltd still serves, and /status says what is damaged ($(head -c 300 $J/phone.out))"; fi
systemctl stop deltos-deltd
rm -f /var/lib/deltos/deltd/personal.sqlite*; cp -a /root/good-personal/* /var/lib/deltos/deltd/
systemctl start deltos-deltd
# A damaged register: identityd stops for good (exit 65) and is not restarted.
systemctl stop deltos-identityd
mkdir -p /root/good-identity && cp -a /var/lib/deltos/identity/identity.sqlite* /root/good-identity/
rm -f /var/lib/deltos/identity/identity.sqlite-wal /var/lib/deltos/identity/identity.sqlite-shm
python3 -c "import sys; f=open(sys.argv[1],'r+b'); f.seek(0); f.write(b'\x42'*4096)" /var/lib/deltos/identity/identity.sqlite
systemctl start deltos-identityd || true
if until_t 30 bash -c "[ \"\$(systemctl show -p ActiveState --value deltos-identityd)\" = failed ]"; then ok "a damaged register stops identityd"; else bad "a damaged register stops identityd ($(systemctl show -p ActiveState,SubState,Result,ExecMainStatus deltos-identityd | tr '\n' ' '))"; fi
n1=$(systemctl show -p NRestarts --value deltos-identityd); sleep 8
check "and it is not restarted on: exit 65, still failed, no more restarts" bash -c "[ \"\$(systemctl show -p ExecMainStatus --value deltos-identityd)\" = 65 ] && [ \"\$(systemctl show -p ActiveState --value deltos-identityd)\" = failed ] && [ \"\$(systemctl show -p NRestarts --value deltos-identityd)\" = '$n1' ]"
check "identityd's log says to restore the box's last backup" bash -c "journalctl -b -u deltos-identityd --no-pager | grep -q 'Restore the box.s last backup'"
rm -f /var/lib/deltos/identity/identity.sqlite*; cp -a /root/good-identity/* /var/lib/deltos/identity/
systemctl reset-failed deltos-identityd
systemctl start deltos-identityd deltos-shelld
systemctl restart deltos-deltd
if until_t 60 bash -c "[ \"\$(G $J/phone http /status)\" = 200 ]"; then ok "with the register put back, the phone is signed in again"; else bad "with the register put back, the phone is signed in again"; fi

# A damaged network registry: deltos-net-render (the real binary, on a copy)
# exits 65 and writes no settings, so no DHCP is served from it.
rm -rf /root/net-damaged && mkdir -p /root/net-damaged/out
cp /var/lib/deltos/network/registry.sqlite /root/net-damaged/registry.sqlite
python3 -c "import sys; f=open(sys.argv[1],'r+b'); f.seek(0); f.write(b'\x42'*4096)" /root/net-damaged/registry.sqlite
/usr/lib/deltos/bin/deltos-net-render /root/net-damaged/registry.sqlite /root/net-damaged/out 2>/root/net-damaged/err; rc=$?
if [ "$rc" = 65 ] && [ -z "$(ls -A /root/net-damaged/out)" ] && grep -q 'damaged' /root/net-damaged/err; then ok "a damaged network registry is refused at boot (exit 65), nothing written"; else bad "a damaged network registry is refused at boot (exit 65), nothing written (rc=$rc: $(head -c 200 /root/net-damaged/err))"; fi
rm -rf /root/net-damaged

# --- the box's health kept over time (deltos-healthd, docs/box-health.md) -----
HDB=/var/lib/deltos/health/health.sqlite
hq() { python3 -I -c "import sqlite3,sys; c=sqlite3.connect('file:$HDB?mode=ro', uri=True); print(c.execute(sys.argv[1]).fetchone()[0])" "$1"; }; export HDB; export -f hq
check "deltos-healthd runs, as its own user, watched like the others" bash -c "[ \"\$(systemctl show -p ActiveState --value deltos-healthd)\" = active ] && [ \"\$(systemctl show -p User --value deltos-healthd)\" = deltos-health ] && [ \"\$(systemctl show -p WatchdogUSec --value deltos-healthd)\" = 1min ]"
if until_t 90 bash -c "[ \"\$(python3 -I -c \"import sqlite3; print(sqlite3.connect('file:$HDB?mode=ro', uri=True).execute('SELECT count(*) FROM points').fetchone()[0])\")\" -ge 2 ]"; then ok "it keeps a reading every minute"; else bad "it keeps a reading every minute ($(journalctl -b -u deltos-healthd --no-pager | tail -3 | tr '\n' ' '))"; fi
check "a reading has the box's memory, load and the space DeltOS lives on" bash -c "[ \"\$(hq 'SELECT count(*) FROM points WHERE memory_total > 0 AND load IS NOT NULL AND storage_free_min > 0')\" -ge 1 ]"
if until_t 70 bash -c "[ \"\$(hq \"SELECT count(DISTINCT service) FROM events WHERE service IN ('home','identity') AND event='restarted'\")\" = 2 ]"; then ok "it kept deltd's and identityd's restarts after they froze"; else bad "it kept deltd's and identityd's restarts after they froze ($(hq "SELECT group_concat(service||':'||event||':'||detail, ' ') FROM events"))"; fi
check "its history is readable by deltd's group and nobody else" bash -c "[ \"\$(stat -c %a:%U:%G /var/lib/deltos/health)\" = 2750:deltos-health:deltos-deltd ] && runuser -u deltos-deltd -- python3 -I -c \"import sqlite3; sqlite3.connect('file:$HDB?mode=ro', uri=True).execute('SELECT 1 FROM points').fetchone()\" && ! runuser -u deltos-dns -- cat $HDB"

# --- certificate renewal ------------------------------------------------------
# Nothing due: nothing changes and deltd is left alone.
old=$(pid deltos-deltd); before=$(sha256sum /var/lib/deltos/tls/deltos.lan.crt)
systemctl start deltos-tls.service
sleep 3
check "a daily check with nothing due changes nothing and leaves deltd running" bash -c "[ \"\$(sha256sum /var/lib/deltos/tls/deltos.lan.crt)\" = '$before' ] && [ \"\$(systemctl show -p MainPID --value deltos-deltd)\" = $old ]"
# A server certificate gone (as if renewal were due): reissued from the same
# CA, deltd restarted onto it, and a device that trusted the box once still does.
rm /var/lib/deltos/tls/deltos.lan.crt
systemctl start deltos-tls.service
if until_t 30 bash -c "p=\$(systemctl show -p MainPID --value deltos-deltd); [ \"\$p\" != 0 ] && [ \"\$p\" != $old ] && systemctl is-active --quiet deltos-deltd"; then ok "a reissued certificate restarts deltd"; else bad "a reissued certificate restarts deltd"; fi
if until_t 30 bash -c "$P curl -s --max-time 5 --cacert $CA -o /dev/null https://home.deltos.lan/api/v1/openapi.json"; then ok "the renewed certificate is trusted by the device that trusted the box once"; else bad "the renewed certificate is trusted by the device that trusted the box once"; fi
check "the CA did not change" bash -c "[ \"\$(openssl x509 -in /var/lib/deltos/ca/ca.crt -noout -fingerprint -sha256 | sed 's/.*=//')\" = '$FP_BOX' ]"

# --- a checked change takes effect without a reboot --------------------------
# configure_ap through authorize()/apply(), with a test stand-in for shelld.
old=$(pid deltos-hostapd); dns_before=$(pid deltos-dnsmasq)
$S/bin/configure_ap_standin /var/lib/deltos/network/registry.sqlite /run/deltos/network "DeltOS VM Test" "test-only passphrase" GB 11 >> "$OUT" 2>&1
check "configure_ap rewrote hostapd.conf (channel 11), still 0600" bash -c "grep -q '^channel=11$' /run/deltos/network/hostapd.conf && [ \"\$(stat -c %a /run/deltos/network/hostapd.conf)\" = 600 ]"
if until_t 30 bash -c "p=\$(systemctl show -p MainPID --value deltos-hostapd); [ \"\$p\" != 0 ] && [ \"\$p\" != $old ]"; then ok "the watcher restarted hostapd"; else bad "the watcher restarted hostapd ($(systemctl show -p ActiveState,SubState,Result deltos-net-changed.path deltos-net-changed.service | tr '\n' ' '); $(systemctl list-jobs --no-pager | tr '\n' '|'))"; fi
if until_t 30 bash -c "iw dev wlan0 info | grep -q 'channel 11 '"; then ok "the radio is on channel 11"; else bad "the radio is on channel 11 ($(iw dev wlan0 info | grep channel))"; fi
if until_t 90 bash -c "$P iw dev wlan1 link | grep -q 'freq: 2462'"; then ok "the phone follows the hotspot to channel 11"; else bad "the phone follows the hotspot to channel 11"; fi
check "dnsmasq was not restarted by a radio change" test "$(pid deltos-dnsmasq)" = "$dns_before"

# --- backup and restore (docs/box-backup.md) ----------------------------------
# A folder stands in for the mounted USB drive. The backup is made after the
# channel change above, so the restore must bring channel 11 back too.
DRIVE=/srv/backup-drive; mkdir -p $DRIVE
BK=/usr/lib/deltos/bin/deltos-backup
BPASS="vm test backup passphrase"
t0=$(date +%s)
check "root makes an encrypted backup at the console" bash -c "echo '$BPASS' | $BK create --to $DRIVE --passphrase-stdin"
info "backup took $(( $(date +%s) - t0 )) s"
BID=$($BK list $DRIVE | awk 'NR==1{print $1}')
info "backup $BID: $(stat -c %s $DRIVE/$BID 2>/dev/null) bytes; the pack is $(stat -c %s /var/lib/deltos/packs/science.wax) bytes"
check "the drive holds the one backup file and nothing else" test "$(ls -A $DRIVE | wc -l)" = 1
check "nothing in it is readable without the passphrase" bash -c "head -c 22 $DRIVE/$BID | grep -q '^age-encryption.org/v1' && ! grep -a -q -e 'SQLite format' -e 'DeltOS VM Test' -e 'test-only passphrase' -e 'BEGIN' $DRIVE/$BID"
check "the backup file is the admin's alone (0600)" test "$(stat -c %a $DRIVE/$BID)" = 600
check "a wrong passphrase is refused" bash -c "! echo 'not the right passphrase' | $BK review --from $DRIVE $BID --passphrase-stdin"
check "a non-root user cannot make a backup" bash -c "! echo '$BPASS' | runuser -u nobody -- $BK create --to /tmp --passphrase-stdin"
SSL_FP() { openssl x509 -in /var/lib/deltos/ca/ca.crt -noout -fingerprint -sha256 | sed 's/.*=//'; }
FP_OLD=$(SSL_FP)

cp $CAPREC /tmp/capability-before-restore.json
# A fresh box: every piece of state thrown away and set up again from
# nothing, with a different Wi-Fi name, a new first admin and (at start) a
# new certificate authority. The pack file stays, as on a box whose SD card
# kept its packs; the review must notice it is there.
systemctl stop deltos-deltd deltos-shelld deltos-identityd deltos-hostapd deltos-dnsmasq deltos-uplink-firewall deltos-hotspot-address deltos-net-render deltos-net-changed.path
rm -rf /var/lib/deltos/identity /var/lib/deltos/ca /var/lib/deltos/tls /var/lib/deltos/network /var/lib/deltos/b4 /var/lib/deltos/shelld /var/lib/deltos/apps
systemd-tmpfiles --create /usr/lib/tmpfiles.d/deltos.conf
cat > /root/fresh.conf <<'CONF'
mode=hotspot
interface=wlan0
address=10.42.0.1/24
uplink_interface=eth0
ssid=Fresh Box
passphrase=fresh box passphrase
country=GB
channel=1
CONF
/usr/lib/deltos/bin/deltos-net-provision /var/lib/deltos/network/registry.sqlite /root/fresh.conf >/dev/null
rm /root/fresh.conf
runuser -u deltos-identity -- /usr/lib/deltos/bin/deltos-identity-provision --display-name "Fresh Admin" --sign-in-name fresh > /root/fresh-admin.txt
FRESH_PW=$(sed -n 's/^Password, shown this once and never stored: //p' /root/fresh-admin.txt)
systemctl start deltos-box.target
until_t 120 systemctl is-active --quiet deltos-deltd.service
FP_FRESH=$(SSL_FP)
info "fresh box CA: $FP_FRESH"
check "the fresh box made its own, different certificate stamp" bash -c "[ -n '$FP_FRESH' ] && [ '$FP_FRESH' != '$FP_OLD' ]"
HS="curl -s -o /dev/null -w %{http_code} --max-time 10 --resolve home.deltos.lan:443:127.0.0.1"
check "a device that trusted the old box does not trust the fresh one" bash -c "! $HS --cacert $CA https://home.deltos.lan/api/v1/openapi.json"

# Review, then restore.
echo "$BPASS" | $BK review --from $DRIVE $BID --passphrase-stdin > /tmp/review.txt 2>&1
cat /tmp/review.txt >> "$OUT"
RID=$(sed -n 's/^To restore it: deltos-backup restore //p' /tmp/review.txt)
check "the review shows the backup's stamp, people, Wi-Fi and pack" bash -c "grep -q 'certificate (stamp): $FP_OLD' /tmp/review.txt && grep -q 'admins who can sign in: admin' /tmp/review.txt && grep -q 'Wi-Fi name \"DeltOS VM Test\"' /tmp/review.txt && grep -q '^  pack ' /tmp/review.txt && ! grep -q reinstall /tmp/review.txt"
check "the review changed nothing live" test "$(SSL_FP)" = "$FP_FRESH"
check "a restore is not started without typing restore" bash -c "! echo no | $BK restore $RID"
t0=$(date +%s)
check "root restores the reviewed backup" bash -c "$BK restore $RID --yes"
info "restore took $(( $(date +%s) - t0 )) s"
for u in deltos-identityd deltos-deltd deltos-hostapd deltos-dnsmasq; do
  if until_t 90 systemctl is-active --quiet "$u.service"; then ok "$u is running after the restore"; else bad "$u is running after the restore ($(systemctl is-active $u.service))"; fi
done
check "the certificate stamp is the backed-up box's again" test "$(SSL_FP)" = "$FP_OLD"
check "the restore notes the restored backup as the box's last" bash -c "grep -q '\"restored_at\":' /var/lib/deltos/last-backup/stamp.json"
info "failed units after the restore: $(systemctl list-units --failed --plain --no-legend 'deltos-*' | tr '\n' ' ')"; check "no DeltOS unit failed after the restore" test "$(systemctl list-units --failed --plain --no-legend 'deltos-*' | wc -l)" = 0
check "owners and modes came back (CA root 0700/0600, register deltos-identity 0700, server keys root:deltos-deltd 0640)" bash -c "[ \"\$(stat -c '%a %U' /var/lib/deltos/ca)\" = '700 root' ] && [ \"\$(stat -c '%a %U' /var/lib/deltos/ca/ca.key)\" = '600 root' ] && [ \"\$(stat -c '%a %U' /var/lib/deltos/identity)\" = '700 deltos-identity' ] && [ \"\$(stat -c '%a %U' /var/lib/deltos/identity/identity.sqlite)\" = '600 deltos-identity' ] && [ \"\$(stat -c '%a %U %G' /var/lib/deltos/tls/deltos.lan.key)\" = '640 root deltos-deltd' ] && [ \"\$(stat -c '%a %U' /var/lib/deltos/network)\" = '700 root' ]"
if until_t 60 bash -c "$HS --cacert $CA https://home.deltos.lan/api/v1/openapi.json | grep -q 200"; then ok "a device that trusted the box before the restore trusts it again, with nothing to set up"; else bad "a device that trusted the box before the restore trusts it again"; fi
if until_t 60 bash -c "iw dev wlan0 info | grep -q 'ssid DeltOS VM Test' && iw dev wlan0 info | grep -q 'channel 11 '"; then ok "the hotspot's name and channel came back"; else bad "the hotspot's name and channel came back"; fi
if until_t 120 joined && until_t 60 bash -c "$P iw dev wlan1 link | grep -q 'freq: 2462'"; then ok "the phone rejoins the restored hotspot on its own"; else bad "the phone rejoins the restored hotspot on its own"; fi
$P busybox udhcpc -i wlan1 -n -q -f -t 10 -T 2 -s /tmp/udhcpc.sh >/dev/null 2>&1 || true
rm -f $J/admin $J/admin.csrf
if until_t 30 bash -c "[ \"\$(W $J/admin https POST /session '{\"sign_in_name\":\"admin\",\"password\":\"$ADMIN_PW\"}')\" = 200 ]"; then ok "the backed-up admin signs in over HTTPS from the phone with their old password"; else bad "the backed-up admin signs in over HTTPS with their old password ($(cat $J/admin.out 2>/dev/null))"; fi
check "the fresh box's throwaway admin is gone" bash -c "[ \"\$(W $J/fresh https POST /session '{\"sign_in_name\":\"fresh\",\"password\":\"$FRESH_PW\"}')\" != 200 ]"
check "the restore left this hardware's own capability record in place" cmp -s $CAPREC /tmp/capability-before-restore.json
rm -f $J/phone.csrf
check "the student's remembered phone signs in again without the card" test "$(W $J/phone http POST /session '')" = 200
check "search still finds the page after the restore" bash -c "[ \"\$(G $J/phone http '/search?q=evaporation')\" = 200 ] && grep -q 'Water cycle' $J/phone.out"
LF after-restore
check "the replaced state is kept once, root-only" test "$(stat -c '%a %U' /var/lib/deltos/.restore-previous)" = "700 root"
rm -f /root/fresh-admin.txt

# --- memory after every test, and a class signing in at once ---------------
{
  echo "after_mem_used_kib=$(awk '/MemTotal/{t=$2} /MemAvailable/{a=$2} END{print t-a}' /proc/meminfo)"
  for u in deltos-hostapd deltos-dnsmasq deltos-identityd deltos-shelld deltos-deltd; do echo "after_${u}_rss_kib=$(rss $u VmRSS) peak_kib=$(rss $u VmHWM)"; done
  # identityd's own code, in a separate process: 40 sign-ins at once on this
  # machine's cores. Memory only; times under emulation mean nothing.
  [ -x $S/bin/signin_burst ] && $S/bin/signin_burst 40 shared
} >> "$M" 2>&1

# --- outcome -----------------------------------------------------------------
info "memory in use: $(free -m | awk '/Mem:/{print $3}') MB of $(free -m | awk '/Mem:/{print $2}') MB"
for u in deltos-hostapd deltos-dnsmasq deltos-identityd deltos-deltd; do
  info "$u memory $(systemctl show -p MemoryCurrent --value $u.service | awk '{printf "%.1f MB", $1/1048576}')"
done
journalctl -b -u 'deltos-*' --no-pager > "$S/results/journal.txt" 2>&1
if [ "$FAILS" = 0 ]; then echo "RESULT PASS" | tee -a "$OUT" > /dev/console; else echo "RESULT FAIL ($FAILS)" | tee -a "$OUT" > /dev/console; fi
sync
