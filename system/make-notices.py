#!/usr/bin/env python3
"""Write crates/deltlib/notices.json: the licences of the software in DeltOS.

Every program the box runs is built from this repository's Rust crates and
the crates they depend on (normal dependencies only: a build or test tool is
not in what the box ships). For each of those outside crates this lists the
name, version and licence Cargo knows, and the licence and notice files the
crate itself carries, word for word, so the copyright lines its licence asks
to be kept are kept (docs/webos.md, stage 25). Identical files are stored
once. DeltOS's own licence is the repository's LICENSE.

Both box architectures are walked (aarch64 and x86_64 Linux), so a crate
only one of them needs is listed too (Cargo downloads a crate it has not
yet, to read its licence files).

Run it after Cargo.lock changes; `cargo test -p deltlib --test notices`
fails until it has been.

    system/make-notices.py
"""
import hashlib
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
OUT = os.path.join(ROOT, "crates", "deltlib", "notices.json")
# the crates whose programs install.sh puts on the box
BOX = ["deltlib", "deltos-apps", "deltos-backup", "deltos-health", "deltos-identity", "deltos-net", "deltos-shelld", "deltos-tls"]
PLATFORMS = ["aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"]
NOTICE_FILES = ("license", "licence", "copying", "notice", "unlicense", "copyright")


def box_packages():
    found = {}
    for plat in PLATFORMS:
        m = json.loads(subprocess.check_output(
            [os.environ.get("CARGO", "cargo"), "metadata", "--format-version", "1", "--locked",
             "--filter-platform", plat], cwd=ROOT))
        by_id = {p["id"]: p for p in m["packages"]}
        nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
        members = set(m["workspace_members"])
        todo = [i for i in members if by_id[i]["name"] in BOX]
        seen = set()
        while todo:
            i = todo.pop()
            if i in seen:
                continue
            seen.add(i)
            for d in nodes[i]["deps"]:
                if any(k["kind"] is None for k in d["dep_kinds"]):
                    todo.append(d["pkg"])
        for i in seen - members:
            p = by_id[i]
            found[(p["name"], p["version"])] = p
    return [found[k] for k in sorted(found)]


def main():
    texts, index, packages = [], {}, []
    for p in box_packages():
        d = os.path.dirname(p["manifest_path"])
        refs = []
        for f in sorted(os.listdir(d)):
            path = os.path.join(d, f)
            if not f.lower().startswith(NOTICE_FILES) or not os.path.isfile(path):
                continue
            with open(path, encoding="utf-8", errors="replace") as fh:
                t = fh.read().replace("\r\n", "\n").strip() + "\n"
            key = hashlib.sha256(" ".join(t.split()).encode()).hexdigest()
            if key not in index:
                index[key] = len(texts)
                texts.append(t)
            if index[key] not in refs:
                refs.append(index[key])
        packages.append({
            "name": p["name"],
            "version": p["version"],
            "licence": p["license"] or "",
            "repository": p.get("repository") or "",
            # who wrote it, for a crate that carries no licence file of its own
            "authors": (p.get("authors") or []) if not refs else [],
            "notices": refs,
        })
    with open(os.path.join(ROOT, "LICENSE"), encoding="utf-8") as fh:
        own = fh.read()
    doc = {
        "made_by": "system/make-notices.py from Cargo.lock; do not edit by hand",
        "deltos": {"licence": "MIT", "text": own},
        "packages": packages,
        "texts": texts,
    }
    with open(OUT, "w", encoding="utf-8") as fh:
        json.dump(doc, fh, ensure_ascii=False, indent=0, separators=(",", ":"))
        fh.write("\n")
    print(f"{OUT}: {len(packages)} crates, {len(texts)} distinct licence files, {os.path.getsize(OUT)} bytes",
          file=sys.stderr)


if __name__ == "__main__":
    main()
