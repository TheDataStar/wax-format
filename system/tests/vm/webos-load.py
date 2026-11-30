#!/usr/bin/env python3
"""What the DeltOS WebOS costs the box, measured from the virtual phone.

Run by guest-test.sh inside the phone's network namespace, over the virtual
Wi-Fi, against the real deltd (docs/webos.md §5, stage 5). It loads the
screen the way a browser does on a first visit: the page, then its
stylesheet and script, then every module those import (dynamic imports, the
apps not yet opened, are left out), asking for gzip. Then a second visit
(the page revalidated, nothing else), the whole screen with every app, and
forty phones opening the screen at once, with deltd's own CPU time and
memory read before and after.

    webos-load.py DELTD_PID MEASURE_FILE

Prints TAP-style "ok - ..." / "not ok - ..." lines and "# ..." notes, and
appends key=value lines to MEASURE_FILE. Exits 0 whatever the results; the
caller counts the "not ok" lines.

Under emulation (TCG) the CPU figures say how the box's work compares, not
what a real board takes: real-hardware testing is on hold.
"""
import http.client
import os
import re
import sys
import threading
import time
from urllib.parse import urljoin, urlparse

PID, MEASURE = int(sys.argv[1]), sys.argv[2]
HOME = "home.deltos.lan"
FIRST_VISIT_BUDGET = 60_000  # the browser check's budget (docs/webos.md §5)
PHONES = 40
FAILS = 0


def check(what, good, detail=""):
    global FAILS
    print(("ok - " if good else "not ok - ") + what, flush=True)
    if not good:
        FAILS += 1
        if detail:
            print("# " + str(detail)[:400], flush=True)


measured = []


def note(key, value):
    print(f"# {key}={value}", flush=True)
    measured.append(f"{key}={value}")


class Phone:
    """One browser connection: HTTP/1.1 keep-alive, gzip, no cache."""

    def __init__(self):
        self.c = http.client.HTTPConnection(HOME, 80, timeout=120)

    def get(self, path, headers=None):
        h = {"Accept-Encoding": "gzip", "Accept": "*/*", "User-Agent": "DeltOS-check"}
        h.update(headers or {})
        self.c.request("GET", path, headers=h)
        r = self.c.getresponse()
        body = r.read()
        # bytes on the wire: status line, headers and the body as sent
        head = len(f"HTTP/1.1 {r.status} {r.reason}\r\n") + sum(len(k) + len(v) + 4 for k, v in r.getheaders()) + 2
        return r, body, head + len(body)

    def close(self):
        self.c.close()


def decoded(r, body):
    if r.getheader("Content-Encoding") == "gzip":
        import gzip

        return gzip.decompress(body)
    return body


# the module graph: `import ... from "./x.js"`, `export ... from "./x.js"`, `import "./x.js"`
STATIC = re.compile(r'^\s*(?:(?:import|export)\s[^;]*?\bfrom\s*|import\s*)["\'](\.{1,2}/[^"\']+)["\']', re.M)
DYNAMIC = re.compile(r'import\(\s*["\'](\.{1,2}/[^"\']+)["\']\s*\)')


def files_of_first_visit(phone, with_apps=False):
    """Walk the screen as a browser would: [(path, response, wire bytes)]."""
    r, body, wire = phone.get("/")
    out = [("/", r, wire)]
    html = decoded(r, body).decode()
    todo = re.findall(r'<link[^>]+rel="stylesheet"[^>]+href="([^"]+)"', html) + re.findall(r'<link[^>]+href="([^"]+)"[^>]+rel="stylesheet"', html)
    todo += re.findall(r'<script[^>]+src="([^"]+)"', html)
    todo += re.findall(r'<link[^>]+rel="(?:icon|modulepreload)"[^>]+href="([^"]+)"', html)
    seen = set()
    while todo:
        u = todo.pop(0)
        p = urlparse(urljoin("http://" + HOME + "/", u)).path
        if p in seen or urlparse(u).netloc not in ("", HOME):
            continue
        seen.add(p)
        r, body, wire = phone.get(p)
        out.append((p, r, wire))
        if p.endswith(".js") and r.status == 200:
            text = decoded(r, body).decode()
            deps = STATIC.findall(text) + (DYNAMIC.findall(text) if with_apps else [])
            todo += [urljoin(p, d) for d in deps]
    return out


def cpu_seconds(pid):
    f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    return (int(f[11]) + int(f[12])) / os.sysconf("SC_CLK_TCK")


def rss_kib(pid):
    for line in open(f"/proc/{pid}/status"):
        if line.startswith("VmRSS:"):
            return int(line.split()[1])
    return 0


# --- one phone, first visit ---------------------------------------------------
ph = Phone()
t0 = time.monotonic()
first = files_of_first_visit(ph)
first_ms = (time.monotonic() - t0) * 1000
first_bytes = sum(w for _, _, w in first)
bad = [(p, r.status) for p, r, _ in first if r.status != 200]
check(f"a first visit loads the page and its {len(first) - 1} files, every one 200", not bad and len(first) > 5, bad)
unzipped = [p for p, r, _ in first if r.getheader("Content-Encoding") != "gzip" and int(r.getheader("Content-Length") or 0) >= 1024]
check("every file of 1 KiB or more comes gzipped", not unzipped, unzipped)
immutable = [p for p, r, _ in first if p.startswith("/os/") and "immutable" not in (r.getheader("Cache-Control") or "")]
check("every file but the page is cached for good (immutable)", not immutable, immutable)
note("webos_first_visit_files", len(first))
note("webos_first_visit_bytes", first_bytes)
note("webos_first_visit_ms_one_connection", round(first_ms))
check(f"the first visit is under the browser check's budget ({FIRST_VISIT_BUDGET:,} bytes)", first_bytes < FIRST_VISIT_BUDGET, first_bytes)

# --- the same phone, a second visit: the page revalidated, nothing else --------
etag = first[0][1].getheader("ETag")
t0 = time.monotonic()
r, _, wire = ph.get("/", {"If-None-Match": etag} if etag else {})
second_ms = (time.monotonic() - t0) * 1000
check("a second visit is answered 304 Not Modified", r.status == 304, r.status)
note("webos_second_visit_bytes", wire)
note("webos_second_visit_ms", round(second_ms))
ph.close()

# --- every file the screen has, apps not yet opened included -------------------
ph = Phone()
whole = files_of_first_visit(ph, with_apps=True)
ph.close()
note("webos_whole_screen_files", len(whole))
note("webos_whole_screen_bytes", sum(w for _, _, w in whole))
check("every app's files load too", all(r.status == 200 for _, r, _ in whole))

# --- forty phones open the screen at once ----------------------------------------
results = [None] * PHONES
start = threading.Barrier(PHONES + 1)


def phone(i):
    p = Phone()
    start.wait()
    t = time.monotonic()
    try:
        files = files_of_first_visit(p)
        results[i] = (all(r.status == 200 for _, r, _ in files), (time.monotonic() - t) * 1000, sum(w for _, _, w in files))
    except Exception as e:  # noqa: BLE001 - reported as a failure below
        results[i] = (False, (time.monotonic() - t) * 1000, repr(e))
    finally:
        p.close()


rss0, cpu0 = rss_kib(PID), cpu_seconds(PID)
threads = [threading.Thread(target=phone, args=(i,)) for i in range(PHONES)]
for t in threads:
    t.start()
t0 = time.monotonic()
start.wait()
for t in threads:
    t.join()
wall = (time.monotonic() - t0) * 1000
cpu = cpu_seconds(PID) - cpu0
rss1 = rss_kib(PID)
oks = [x for x in results if x and x[0]]
times = sorted(x[1] for x in results if x)
check(f"{PHONES} phones opening the screen at once all get it whole", len(oks) == PHONES, [x for x in results if not (x and x[0])][:3])
note("webos_40_phones_wall_ms", round(wall))
note("webos_40_phones_slowest_ms", round(times[-1]))
note("webos_40_phones_median_ms", round(times[len(times) // 2]))
note("webos_40_phones_bytes", sum(x[2] for x in oks))
note("webos_first_visit_deltd_cpu_ms", round(cpu * 1000 / PHONES, 2))
note("webos_40_phones_deltd_rss_kib_before", rss0)
note("webos_40_phones_deltd_rss_kib_after", rss1)

with open(MEASURE, "a") as f:
    f.write("\n".join(measured) + "\n")
print(f"# webos-load: {FAILS} failed", flush=True)
