#!/usr/bin/env python3
"""Print the download URLs of the arm64 .debs a set of packages needs beyond
what the Ubuntu 24.04 cloud image already has.

    deb-closure.py MANIFEST PACKAGES_FILE... -- PKG...

MANIFEST is the image's package manifest (name<TAB>version per line);
PACKAGES_FILE are noble's Packages indexes (main, universe, -updates,
-security), newest last so a later file's version wins. Only the first
alternative of each dependency is followed; Recommends are not."""
import re
import sys

args = sys.argv[1:]
cut = args.index("--")
manifest, indexes, wanted = args[0], args[1:cut], args[cut + 1:]
have = {l.split()[0].split(":")[0] for l in open(manifest) if l.strip()}
pkgs, provides = {}, {}
for f in indexes:
    for block in open(f, encoding="utf-8", errors="replace").read().split("\n\n"):
        fields = dict(re.findall(r"^([A-Za-z-]+): (.*)$", block, re.M))
        if "Package" not in fields:
            continue
        pkgs[fields["Package"]] = fields
        for p in fields.get("Provides", "").split(","):
            p = p.strip().split(" ")[0]
            if p:
                provides.setdefault(p, fields["Package"])
need, todo = [], list(wanted)
seen = set()
while todo:
    n = todo.pop()
    n = n.split(":")[0]
    if n in seen or n in have:
        continue
    seen.add(n)
    if n not in pkgs:
        if n in provides:
            if provides[n] in have:
                continue
            todo.append(provides[n])
            continue
        sys.exit(f"not found: {n}")
    need.append(n)
    for key in ("Pre-Depends", "Depends"):
        for dep in pkgs[n].get(key, "").split(","):
            alts = [a.strip().split(" ")[0] for a in dep.split("|") if a.strip()]
            if not alts or any(a.split(":")[0] in have for a in alts):
                continue
            todo.append(alts[0])
for n in sorted(need):
    print("https://ports.ubuntu.com/ubuntu-ports/" + pkgs[n]["Filename"])
