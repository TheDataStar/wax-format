#!/usr/bin/env python3
"""Pack a folder into an add-on bundle (docs/addon-platform.md §5,
docs/shelld.md §4): a plain tar of files and folders only, names sorted,
times and owners fixed, so the same folder always makes the same bytes.

    make-bundle.py DIR OUT.deltos-addon

DIR holds deltos-app.toml, the Compose file it names, LICENCE, the icon and
images/<service>.oci.tar. Sign OUT afterwards with the add-on key
(`minisign -S -m OUT`), which writes OUT.minisig beside it.
"""
import os, sys, tarfile

T = 1_790_000_000


def main():
    src, out = sys.argv[1:3]
    if not os.path.isfile(os.path.join(src, "deltos-app.toml")):
        sys.exit(f"{src} has no deltos-app.toml")
    names = []
    for root, dirs, files in os.walk(src):
        dirs.sort()
        for d in dirs:
            names.append(os.path.relpath(os.path.join(root, d), src) + "/")
        for f in files:
            p = os.path.join(root, f)
            if os.path.islink(p) or not os.path.isfile(p):
                sys.exit(f"{p}: only plain files go in a bundle")
            names.append(os.path.relpath(p, src))
    with tarfile.open(out + ".part", "w", format=tarfile.GNU_FORMAT) as t:
        for n in sorted(names):
            ti = tarfile.TarInfo(n)
            ti.mtime, ti.uid, ti.gid, ti.uname, ti.gname = T, 0, 0, "", ""
            if n.endswith("/"):
                ti.type, ti.mode = tarfile.DIRTYPE, 0o755
                t.addfile(ti)
            else:
                p = os.path.join(src, n)
                ti.size, ti.mode = os.path.getsize(p), 0o644
                with open(p, "rb") as f:
                    t.addfile(ti, f)
    os.replace(out + ".part", out)


if __name__ == "__main__":
    main()
