#!/usr/bin/env python3
"""The learning half of the box, end to end, from the virtual phone.

Run by guest-test.sh inside the phone's network namespace, against the real
services: deltd (personal data, reading, Classroom, export, admin endpoints),
identityd (sign-in, progress events, class progress) and deltos-shelld
(admin actions). Every request goes over the virtual Wi-Fi to the box's own
names, plain HTTP for the student and HTTPS for the admin and the teacher,
exactly as a browser would send it.

    learning-flow.py CA_PEM ADMIN_PASSWORD STATE_FILE [after-restart|after-restore]

Prints TAP-style "ok - ..." / "not ok - ..." lines and "# ..." notes, and
writes what the later stages of guest-test.sh need (ids, the student's
device cookie) to STATE_FILE as JSON. Exits 0 whatever the results; the
caller counts the "not ok" lines.
"""
import http.cookiejar
import io
import json
import os
import socket
import ssl
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile

CA, ADMIN_PW, STATE = sys.argv[1], sys.argv[2], sys.argv[3]
MODE = sys.argv[4] if len(sys.argv) > 4 else "flow"
HOME = "home.deltos.lan"
TLS = ssl.create_default_context(cafile=CA)
if os.environ.get("LEARNING_FLOW_RESOLVE"):
    # Outside the VM only: every box name to one address (the VM has the
    # box's own DNS, with its wildcard pack zone, and never sets this).
    _addr, _real = os.environ["LEARNING_FLOW_RESOLVE"], socket.getaddrinfo
    socket.getaddrinfo = lambda h, *a, **k: _real(_addr if h.endswith(".lan") else h, *a, **k)
FAILS = 0
state = {}


def say(line):
    print(line, flush=True)


def check(what, cond, detail=""):
    global FAILS
    if cond:
        say(f"ok - {what}")
    else:
        FAILS += 1
        say(f"not ok - {what}")
        if detail:
            say(f"# {str(detail)[:600]}")
    return bool(cond)


class Browser:
    """One browser: its own cookies and anti-forgery token, like a real one."""

    def __init__(self, name):
        self.name = name
        self.jar = http.cookiejar.CookieJar()
        self.csrf = ""
        self.opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPCookieProcessor(self.jar),
            urllib.request.HTTPSHandler(context=TLS),
        )

    def req(self, scheme, method, path, body=None, host=HOME, origin=None, raw=False):
        url = f"{scheme}://{host}{path if path.startswith('/') and host != HOME else '/api/v1' + path}"
        data = None
        h = {}
        if body is not None:
            data = json.dumps(body).encode()
            h["Content-Type"] = "application/json"
        if method not in ("GET", "HEAD"):
            h["Origin"] = origin or f"{scheme}://{HOME}"
            h["X-Delt-CSRF"] = self.csrf
        r = urllib.request.Request(url, data=data, method=method, headers=h)
        try:
            resp = self.opener.open(r, timeout=30)
            status, headers, payload = resp.status, resp.headers, resp.read()
        except urllib.error.HTTPError as e:
            status, headers, payload = e.code, e.headers, e.read()
        if raw:
            return status, headers, payload
        try:
            v = json.loads(payload) if payload else {}
        except ValueError:
            v = {"_text": payload[:200].decode("utf-8", "replace")}
        if isinstance(v, dict) and v.get("csrf_token"):
            self.csrf = v["csrf_token"]
        return status, v

    def cookie(self, name):
        for c in self.jar:
            if c.name == name:
                return c.value
        return None


def job(b, scheme, location, limit=180):
    """Wait for a job to end; its last state."""
    v = {}
    for _ in range(limit):
        st, v = b.req(scheme, "GET", location.removeprefix("/api/v1"))
        if st != 200 or v.get("state") != "running":
            return st, v
        time.sleep(1)
    return 0, v


def step(name, fn):
    """Run one part; a crash in it is one failure, not the end of the run."""
    try:
        fn()
    except Exception as e:  # noqa: BLE001 - a test harness reports, never dies
        check(f"{name} ran to the end", False, repr(e))


def later(mode):
    """After deltd restarts, or after a restore: what must last, lasted."""
    st0 = json.load(open(STATE))
    b = Browser("phone")
    b.jar.set_cookie(http.cookiejar.Cookie(0, "delt_device", st0["chidi_device"], None, False, HOME, False, False, "/",
                                           True, False, None, False, None, None, {}))
    st, v = b.req("http", "POST", "/session")
    check(f"{mode}: Chidi's remembered phone starts a session", st == 200, v)
    st, v = b.req("http", "GET", "/me/bookmarks")
    check(f"{mode}: her bookmark is still there", st == 200 and any(x.get("id") == st0.get("bookmark_id") for x in v.get("items", [])), v)
    st, v = b.req("http", "GET", "/me/highlights")
    check(f"{mode}: her note is still there", st == 200 and any("VM note" in (x.get("note") or "") for x in v.get("items", [])), v)
    st, v = b.req("http", "GET", "/classes/5a/lists")
    check(f"{mode}: the class's assigned list is still there", st == 200 and any(x.get("id") == st0.get("class_list") for x in v.get("items", [])), v)
    if mode == "after-restart":
        st, _, _ = b.req("http", "GET", f"/exports/{st0.get('export_job')}/file", raw=True)
        check("after-restart: finished exports are gone (kept in memory only, by design)", st == 404, st)
    say(f"# learning-flow {mode}: {FAILS} failed")


if MODE != "flow":
    try:
        later(MODE)
    except Exception as e:  # noqa: BLE001
        check(f"{MODE} ran to the end", False, repr(e))
    sys.exit(0)


# ---------------------------------------------------------------- people --
admin = Browser("admin")
teacher = Browser("teacher")
phone = Browser("phone")          # Chidi's phone, plain HTTP
phone2 = Browser("phone2")        # Bayo's phone
T_PW = "vm teacher password 1"


def people():
    st, v = admin.req("https", "POST", "/session", {"sign_in_name": "admin", "password": ADMIN_PW})
    check("the admin signs in over HTTPS for the learning checks", st == 200 and v.get("secure") is True, v)
    st, v = admin.req("https", "POST", "/profiles", {
        "display_name": "Ms Okafor", "kind": "passworded", "sign_in_name": "okafor", "password": T_PW,
        "class_or_group": "5a", "roles": [{"role": "teacher", "scope": "5a"}]})
    check("the admin adds a teacher for class 5a (201)", st == 201, v)
    st, v = teacher.req("http", "POST", "/session", {"sign_in_name": "okafor", "password": T_PW})
    check("the teacher's password is refused over plain HTTP", st == 403 and v.get("code") == "secure_connection_required", v)
    st, v = teacher.req("https", "POST", "/session", {"sign_in_name": "okafor", "password": T_PW})
    check("the teacher signs in over HTTPS to a secure session", st == 200 and v.get("secure") is True, v)
    for who, b in (("Chidi", phone), ("Bayo", phone2)):
        st, v = teacher.req("https", "POST", "/profiles", {
            "display_name": who, "kind": "passwordless", "class_or_group": "5a", "roles": [{"role": "student"}]})
        check(f"the teacher adds {who} to class 5a (201)", st == 201, v)
        pid = v.get("profile_id")
        state[f"{who.lower()}_id"] = pid
        st, v = teacher.req("https", "POST", f"/classes/5a/members/{pid}/sign-in-card")
        check(f"the teacher issues {who} a sign-in card", st == 201 and v.get("code"), v)
        st, v = b.req("http", "POST", "/session", {"sign_in_code": v.get("code")})
        check(f"{who} signs in on a phone with the card, plain HTTP", st == 200 and v.get("secure") is False, v)


step("people", people)

# ------------------------------------------------------------ real packs --
PACKS = {}


def library():
    st, v = phone.req("http", "GET", "/packs")
    items = v.get("items", [])
    names = {p.get("archive_uuid"): (p.get("title") or p.get("name") or "") for p in items}
    say(f"# packs the phone sees: {json.dumps(names, ensure_ascii=False)}")
    check("the phone sees every installed real pack (3 or more)", st == 200 and len(items) >= 3, v)
    for q, want, key in (("evaporation", "Water cycle", "science"),
                         ("Ishmael", None, "moby"),
                         ("草枕", None, "kusamakura")):
        st, v = phone.req("http", "GET", "/search?q=" + urllib.parse.quote(q))
        hits = v.get("items", [])
        first = hits[0] if hits else {}
        if want:
            first = next((h for h in hits if want in (h.get("title") or "")), first)
        check(f"search across every pack finds {q!r} ({first.get('title')})", st == 200 and hits and (not want or want in (first.get("title") or "")), v)
        if first:
            PACKS[key] = (first["pack"], first["path"], first.get("title"))
    state["packs"] = PACKS
    for key, (pack, path, _) in PACKS.items():
        st, v = phone.req("http", "GET", f"/packs/{pack}")
        PACKS[key] = PACKS[key] + (v.get("pack_hostname"),)
        st, _, body = phone.req("http", "GET", "/" + urllib.parse.quote(path), host=v.get("pack_hostname"), raw=True)
        check(f"the phone reads the {key} page on its own pack hostname", st == 200 and len(body) > 200, st)


step("library", library)

# ------------------------------------------------------- personal data --
def personal():
    pack, path, title, _ = PACKS["science"]
    st, v = phone.req("http", "GET", f"/packs/{pack}/outline?path={urllib.parse.quote(path)}")
    check("the page's outline (contents list) answers", st == 200 and len(v.get("sections", [])) >= 1, v)
    st, v = phone.req("http", "GET", f"/packs/{pack}/reader?path={urllib.parse.quote(path)}")
    paras = [p for s in v.get("sections", []) for p in s.get("paragraphs", [])]
    check("reader mode gives the page's text without layout", st == 200 and paras, v)
    para = next((p for p in paras if len(p.split()) >= 12), paras[0] if paras else "")
    quote = " ".join(para.split()[3:9])
    say(f"# highlighting: {quote!r}")
    time.sleep(2)
    st, v = phone.req("http", "GET", "/me/history")
    seen = [h.get("path") for h in v.get("items", [])]
    check("the page Chidi read is in her history", st == 200 and path in seen, v)
    st, v = phone.req("http", "POST", "/me/bookmarks", {"pack": pack, "path": path})
    check("Chidi bookmarks the page (201)", st == 201, v)
    state["bookmark_id"] = v.get("id")
    st, v = phone.req("http", "POST", "/me/highlights", {"pack": pack, "path": path, "quote": quote,
                                                        "note": "VM note: rain comes back up"})
    check("Chidi highlights a passage with a private note (201)", st == 201 and v.get("note"), v)
    st, v = phone.req("http", "POST", "/me/highlights", {"pack": pack, "path": path, "quote": "words that are not on this page at all"})
    check("a quote that is not on the page is refused", st == 400, v)
    st, v = phone.req("http", "GET", "/me/bookmarks")
    check("her bookmarks list the page", st == 200 and any(b.get("path") == path for b in v.get("items", [])), v)
    st, v = phone2.req("http", "GET", "/me/bookmarks")
    check("Bayo sees none of Chidi's bookmarks", st == 200 and v.get("items") == [], v)
    st, v = teacher.req("https", "GET", "/me/highlights")
    check("the teacher sees none of Chidi's highlights or notes", st == 200 and v.get("items") == [], v)
    if state.get("bookmark_id"):
        st, v = phone2.req("http", "DELETE", f"/me/bookmarks/{state['bookmark_id']}")
        check("Bayo cannot delete Chidi's bookmark", st == 404, v)
    st, v = phone.req("http", "GET", "/me/export")
    blob = json.dumps(v, ensure_ascii=False)
    check("Chidi takes everything with her as one file (her note in it)", st == 200 and v.get("format") == "deltos-personal-export" and "VM note: rain comes back up" in blob, v)
    st, v = phone.req("http", "POST", "/me/bookmarks", {"pack": pack, "path": path}, origin="http://evil.example")
    check("a write to her data from another site is rejected", st == 403, v)


step("personal", personal)

# -------------------------------------------------------------- classroom --
def classroom():
    sci, sci_path = PACKS["science"][0], PACKS["science"][1]
    moby, moby_path = PACKS["moby"][0], PACKS["moby"][1]
    st, l = teacher.req("https", "POST", "/me/lists", {"name": "Week 1 reading",
                                                       "items": [{"pack": sci, "path": sci_path}, {"pack": moby, "path": moby_path}]})
    check("the teacher makes a reading list of two real pages (201)", st == 201 and len(l.get("items", [])) == 2, l)
    st, a = teacher.req("https", "POST", "/classes/5a/lists", {"list_id": l.get("id")})
    check("the teacher assigns it to class 5a (201)", st == 201, a)
    lid = a.get("id")
    state["class_list"] = lid
    st, v = teacher.req("https", "POST", "/classes/6b/lists", {"list_id": l.get("id")})
    check("the teacher cannot assign to another class (permission_denied)", st == 403 and v.get("code") == "permission_denied", v)
    st, v = phone.req("http", "GET", "/me/lists")
    check("the teacher's list is not in Chidi's own lists", st == 200 and all(x.get("name") != "Week 1 reading" for x in v.get("items", [])), v)
    st, v = phone.req("http", "GET", "/classes/5a/lists")
    check("Chidi sees the assigned list on her phone", st == 200 and any(x.get("name") == "Week 1 reading" for x in v.get("items", [])), v)
    st, v = phone.req("http", "GET", "/classes/6b/lists")
    check("Chidi cannot see another class's lists", st == 403, v)
    # Chidi opens item 1 (entry_viewed as it is served), and the WebOS relays
    # that she completed it; Bayo opens nothing.
    host = PACKS["science"][3]
    st, _, _ = phone.req("http", "GET", "/" + urllib.parse.quote(sci_path), host=host, raw=True)
    check("Chidi opens the first item on her pack hostname", st == 200, st)
    st, v = phone.req("http", "POST", "/progress-events", {"event_id": "vm-done-1", "event_type": "unit_completed",
                                                          "pack_hostname": host, "payload": {"path": sci_path}})
    check("the WebOS reports she completed it (recorded)", st == 200 and v.get("recorded") is True, v)
    st, v = phone.req("http", "POST", "/progress-events", {"event_id": "vm-done-1", "event_type": "unit_completed",
                                                          "pack_hostname": host, "payload": {"path": sci_path}})
    check("the same report sent twice is recorded once", st == 200 and v.get("recorded") is False, v)
    st, v = phone2.req("http", "POST", "/progress-events", {"event_id": "vm-steal", "event_type": "unit_completed",
                                                           "pack_hostname": host, "payload": {"path": sci_path}})
    check("Bayo cannot report progress on Chidi's pack hostname", st in (400, 403), v)
    time.sleep(2)
    path = f"/classes/5a/lists/{lid}/progress"
    st, v = teacher.req("https", "GET", path)
    say(f"# class progress: {json.dumps(v, ensure_ascii=False)[:500]}")
    items = v.get("items", [{}, {}])
    names = lambda xs: sorted(x.get("display_name") for x in xs)  # noqa: E731
    members = names(v.get("members", []))
    check("the teacher sees the class's students and no teacher row",
          st == 200 and {"Bayo", "Chidi"} <= set(members) and "Ms Okafor" not in members, v)
    check("item 1: Chidi opened and completed it, Bayo and Amara did not",
          st == 200 and names(items[0].get("opened", [])) == ["Chidi"] and names(items[0].get("completed", [])) == ["Chidi"], v)
    # Chidi read the Moby-Dick chapter while searching, before it was assigned:
    # that counts as opened (the item's page was viewed), and nobody completed it
    check("item 2: opened by Chidi only (read earlier), completed by nobody",
          st == 200 and names(items[1].get("opened", [])) == ["Chidi"] and items[1].get("completed") == [], v)
    blob = json.dumps(v)
    check("progress shows nothing else Chidi read (no other pack, no history)",
          PACKS["kusamakura"][0] not in blob and "VM note" not in blob, v)
    st, v = phone.req("http", "GET", path)
    check("a student cannot see class progress", st == 403, v)
    tc = teacher.cookie("__Host-delt_session")
    plain = Browser("replay")
    plain.csrf = teacher.csrf
    plain.jar.set_cookie(http.cookiejar.Cookie(0, "delt_session", tc, None, False, HOME, False, False, "/", True,
                                               False, None, False, None, None, {}))
    st, v = plain.req("http", "GET", path)
    check("class progress is refused over plain HTTP, even with the teacher's cookie replayed", st in (401, 403), v)


step("classroom", classroom)

# ----------------------------------------------------------------- export --
def export():
    sci, sci_path, sci_title = PACKS["science"][:3]

    def run(b, body, who="Chidi"):
        st, v = b.req("http", "POST", "/exports", body)
        if st != 202:
            return st, v, None
        st2, j = job(b, "http", f"/jobs/{v['job']}")
        return st2, j, v["job"]

    st, j, jid = run(phone, {"format": "html", "pack": sci, "path": sci_path})
    check("Chidi exports the page as HTML (a job that finishes)", st == 200 and j.get("state") == "done", j)
    st, h, body = phone.req("http", "GET", f"/exports/{jid}/file", raw=True)
    text = body.decode("utf-8", "replace")
    check("the file downloads as HTML, not cached", st == 200 and h.get("Content-Type", "").startswith("text/html") and h.get("Cache-Control") == "no-store", dict(h))
    check("it carries the page, the pack's licence and attribution, and no script",
          "Licence:" in text and "Attribution:" in text and "<script" not in text.lower() and len(text) > 500, text[:300])
    st, _, _ = phone2.req("http", "GET", f"/exports/{jid}/file", raw=True)
    check("Bayo cannot download Chidi's export", st in (403, 404), st)
    state["export_job"] = jid
    # a Japanese vertical-writing page keeps its language
    ja, ja_path = PACKS["kusamakura"][:2]
    st, j, jid2 = run(phone, {"format": "html", "pack": ja, "path": ja_path})
    st, _, body = phone.req("http", "GET", f"/exports/{jid2}/file", raw=True) if jid2 else (0, None, b"")
    check("a Japanese page exports in Japanese (lang=\"ja…\")", st == 200 and b'<html lang="ja' in body, body[:200])
    # her own reading list as an EPUB book
    moby, moby_path = PACKS["moby"][:2]
    st, l = phone.req("http", "POST", "/me/lists", {"name": "My book", "items": [{"pack": sci, "path": sci_path}, {"pack": moby, "path": moby_path}]})
    st, j, jid3 = run(phone, {"format": "epub", "list_id": l.get("id")})
    check("Chidi exports her reading list as an EPUB book", st == 200 and j.get("state") == "done", j)
    st, h, body = phone.req("http", "GET", f"/exports/{jid3}/file", raw=True)
    ok_zip = False
    try:
        z = zipfile.ZipFile(io.BytesIO(body))
        names = z.namelist()
        ok_zip = names[0] == "mimetype" and z.read("mimetype") == b"application/epub+zip" and z.testzip() is None \
            and not any(n.endswith(".js") for n in names)
        say(f"# epub: {len(body)} bytes, {len(names)} files")
    except Exception as e:  # noqa: BLE001
        say(f"# epub unreadable: {e!r}")
    check("the EPUB is a valid book (mimetype first, no script files)", st == 200 and ok_zip, dict(h))
    st, j, _ = run(phone, {"format": "pdf", "pack": sci, "path": sci_path})
    check("a PDF request answers (print-ready page until a PDF engine is measured)", st == 200 and j.get("state") in ("done", "failed"), j)
    say(f"# pdf export job: {json.dumps(j)[:300]}")


step("export", export)

# ---------------------------------------------------------------- admin --
def admin_endpoints():
    # not printer.deltos.lan: guest-test.sh approved that one by hand already
    name = {"name": "projector.deltos.lan", "target": "10.42.0.21", "requested_by": "vm-api"}
    st, v = admin.req("https", "POST", "/network/names", name)
    check("the admin approves a name from the WebOS over HTTPS (deltd -> shelld)", st == 200, v)
    st, v = admin.req("http", "POST", "/network/names", name)
    check("the same from plain HTTP is refused", st in (401, 403), v)
    st, v = teacher.req("https", "POST", "/network/names", name)
    check("a teacher cannot change the box (permission_denied)", st == 403, v)
    st, v = admin.req("https", "GET", "/audit")
    last = [e for e in v.get("entries", []) if e.get("action") == "approve_name" and "projector" in (e.get("args") or "")]
    check("the action log, read from the WebOS, names the admin", st == 200 and last and last[-1].get("result") == "ok" and last[-1].get("by") not in (None, "unknown"), v)
    st, v = admin.req("https", "GET", "/installs")
    check("the admin lists installed packs from the WebOS", st == 200, v)
    st, v = admin.req("https", "GET", "/installs/sources")
    check("the admin lists pack files on drives from the WebOS", st == 200 and isinstance(v.get("packs"), list), v)
    st, v = admin.req("https", "DELETE", "/network/names/projector.deltos.lan")
    check("the admin removes the name again", st == 200, v)
    st, v = admin.req("https", "GET", "/status")
    check("the box's status answers the admin", st == 200, v)


step("admin", admin_endpoints)

state["chidi_device"] = phone.cookie("delt_device")
state["chidi_session"] = phone.cookie("delt_session")
state["chidi_csrf"] = phone.csrf
json.dump(state, open(STATE, "w"))
say(f"# learning-flow: {FAILS} failed")
