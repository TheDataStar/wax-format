"""People for the WebOS checks, made through the box API as a real admin and
teacher would (over HTTPS), with the results in DIR/state.json.

    setup.py DIR

A teacher (okafor) for class 5a, two students with sign-in cards (Chidi,
Aiko), and the admin's password from rig.sh. Every request goes to the box's
own names, mapped to the rig's address here.
"""
import http.cookiejar
import json
import os
import socket
import ssl
import sys
import urllib.error
import urllib.request

DIR, ADDR = sys.argv[1], sys.argv[2]
HOME = "home.deltos.lan"
_real = socket.getaddrinfo
socket.getaddrinfo = lambda h, *a, **k: _real(ADDR if str(h).endswith(".lan") else h, *a, **k)
TLS = ssl.create_default_context(cafile=os.path.join(DIR, "tls", "ca.crt"))
ADMIN_PW = open(os.path.join(DIR, "admin-password")).read().strip()
T_PW = "teacher-password-5a"


class Browser:
    def __init__(self):
        self.jar = http.cookiejar.CookieJar()
        self.csrf = ""
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),
                                                  urllib.request.HTTPCookieProcessor(self.jar),
                                                  urllib.request.HTTPSHandler(context=TLS))

    def req(self, scheme, method, path, body=None):
        h = {}
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            h["Content-Type"] = "application/json"
        if method not in ("GET", "HEAD"):
            h["Origin"] = f"{scheme}://{HOME}"
            h["X-Delt-CSRF"] = self.csrf
        r = urllib.request.Request(f"{scheme}://{HOME}/api/v1{path}", data=data, method=method, headers=h)
        try:
            resp = self.opener.open(r, timeout=30)
            st, payload = resp.status, resp.read()
        except urllib.error.HTTPError as e:
            st, payload = e.code, e.read()
        v = json.loads(payload) if payload else {}
        if isinstance(v, dict) and v.get("csrf_token"):
            self.csrf = v["csrf_token"]
        return st, v


def must(what, st, v, want=(200, 201)):
    if st not in want:
        sys.exit(f"setup: {what} failed: {st} {v}")
    return v


state_path = os.path.join(DIR, "state.json")
state = json.load(open(state_path)) if os.path.exists(state_path) else {}
admin, teacher = Browser(), Browser()
must("admin sign-in", *admin.req("https", "POST", "/session", {"sign_in_name": "admin", "password": ADMIN_PW}))
if "teacher" not in state:
    must("add teacher", *admin.req("https", "POST", "/profiles", {
        "display_name": "Ms Okafor", "kind": "passworded", "sign_in_name": "okafor", "password": T_PW,
        "class_or_group": "5a", "roles": [{"role": "teacher", "scope": "5a"}]}))
    state["teacher"] = {"name": "okafor", "password": T_PW}
must("teacher sign-in", *teacher.req("https", "POST", "/session", {"sign_in_name": "okafor", "password": T_PW}))
for who in ("Chidi", "Aiko"):
    key = who.lower()
    if key not in state:
        v = must(f"add {who}", *teacher.req("https", "POST", "/profiles", {
            "display_name": who, "kind": "passwordless", "class_or_group": "5a", "roles": [{"role": "student"}]}))
        state[key] = {"profile_id": v["profile_id"]}
    # a fresh card each run: the browser checks use it once
    v = must(f"card for {who}", *teacher.req("https", "POST", f"/classes/5a/members/{state[key]['profile_id']}/sign-in-card"))
    state[key]["card"] = v["code"]
state["admin"] = {"name": "admin", "password": ADMIN_PW}
state["addr"] = ADDR
json.dump(state, open(state_path, "w"), indent=1)
print("setup: people ready")
