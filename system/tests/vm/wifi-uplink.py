#!/usr/bin/env python3
"""The box joins a school's Wi-Fi for its internet, from the admin's side.

Run by guest-test.sh inside the phone's network namespace: the admin signs in
over HTTPS on the box's own Wi-Fi, lists the radios, scans with the box's
second radio, joins "VM School" with its password (asked again), and later
reads the state or leaves (docs/box-network-plan.md §3.3, docs/shelld.md §3.7).

    wifi-uplink.py CA_PEM ADMIN_PASSWORD join|state|leave

Prints "ok - ..." / "not ok - ..." lines and "# ..." notes; exits 0.
"""
import http.cookiejar
import json
import ssl
import sys
import time
import urllib.error
import urllib.request

CA, PW, MODE = sys.argv[1], sys.argv[2], sys.argv[3]
BASE = "https://home.deltos.lan/api/v1"
jar = http.cookiejar.CookieJar()
op = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(jar),
                                 urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=CA)))
csrf = ""


def say(s):
    print(s, flush=True)


def check(what, cond, detail=""):
    say(("ok - " if cond else "not ok - ") + what)
    if not cond and detail:
        say(f"# {str(detail)[:500]}")


def req(method, path, body=None):
    global csrf
    h = {"Origin": "https://home.deltos.lan", "X-Delt-CSRF": csrf}
    data = None
    if body is not None:
        data, h["Content-Type"] = json.dumps(body).encode(), "application/json"
    try:
        r = op.open(urllib.request.Request(BASE + path, data=data, method=method, headers=h), timeout=60)
        st, b = r.status, r.read()
    except urllib.error.HTTPError as e:
        st, b = e.code, e.read()
    v = json.loads(b) if b else {}
    if isinstance(v, dict) and v.get("csrf_token"):
        csrf = v["csrf_token"]
    return st, v


st, v = req("POST", "/session", {"sign_in_name": "admin", "password": PW})
check(f"wifi {MODE}: the admin signs in over HTTPS", st == 200 and v.get("secure") is True, v)

if MODE == "join":
    st, w = req("GET", "/network/wifi")
    roles = {r["interface"]: r["role"] for r in w.get("radios", [])}
    check("the box lists its radios: wlan0 runs the hotspot, wlan2 is free", st == 200 and roles.get("wlan0") == "hotspot" and roles.get("wlan2") == "free" and w.get("can_join") is True, w)
    st, s = req("GET", "/network/wifi/wlan0/scan")
    check("the hotspot's radio is never used to scan", st == 400, s)
    seen = []
    for _ in range(5):
        t0 = time.time()
        st, s = req("GET", "/network/wifi/wlan2/scan")
        print(f"# scan: {st} in {time.time() - t0:.1f} s, {[n.get('ssid') for n in s.get('networks', [])]}", flush=True)
        seen = [n for n in s.get("networks", []) if n.get("ssid") == "VM School"]
        if seen:
            break
        time.sleep(3)
    check("the second radio hears the school's network, WPA2", st == 200 and seen and seen[0].get("security") == "wpa2", s)
    body = {"interface": "wlan2", "ssid": "VM School", "security": "wpa2", "passphrase": "vm school wifi 8"}
    st, v = req("POST", "/network/join", body)
    check("joining asks for the admin's password again", st == 403 and v.get("code") == "confirmation_required", v)
    st, v = req("POST", "/network/join", dict(body, confirm_password=PW))
    check("with the password the box joins the school's network", st == 200, v)
elif MODE == "state":
    w = {}
    for _ in range(30):
        st, w = req("GET", "/network/wifi")
        if (w.get("joined") or {}).get("connected") and (w.get("joined") or {}).get("address"):
            break
        time.sleep(2)
    j = w.get("joined") or {}
    check("the admin sees the school's network connected, with its address and signal", j.get("ssid") == "VM School" and j.get("connected") is True and str(j.get("address", "")).startswith("192.168.77.") and j.get("signal_dbm") is not None, w)
    check("the listing never carries the network's password", "vm school wifi 8" not in json.dumps(w), w)
elif MODE == "leave":
    st, v = req("DELETE", "/network/join")
    check("the admin leaves the school's network (no password asked again)", st == 200, v)
    st, w = req("GET", "/network/wifi")
    check("the box no longer lists a joined network", st == 200 and w.get("joined") is None, w)
say(f"# wifi-uplink {MODE}: done")
