#!/usr/bin/env python3
"""Make a one-program OCI image archive (`FROM scratch`) from a static
binary, for an add-on bundle (docs/addon-platform.md §5).

    static-image.py BINARY ARCH /PATH/IN/IMAGE OUT.oci.tar

The image holds the program and the empty folders and files a container
needs to start on a read-only root (/etc/hosts and /etc/resolv.conf, which
Podman mounts over, /tmp, /run, /proc, /sys, /dev). Nothing else: no shell.
Byte for byte the same for the same binary. The program is the image's
`Cmd`, not its `Entrypoint`, so a Compose `command` that names the program
replaces it rather than being handed to it as arguments (found on the
emulated box, 2026-12-10: the door was started as `door door --listen ...`).
"""
import hashlib, io, json, sys, tarfile

T = 1_790_000_000


def tar_bytes(entries):
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.GNU_FORMAT) as t:
        for name, data, mode in entries:
            ti = tarfile.TarInfo(name)
            ti.mtime = T
            ti.mode = mode
            if data is None:
                ti.type = tarfile.DIRTYPE
                t.addfile(ti)
            else:
                ti.size = len(data)
                t.addfile(ti, io.BytesIO(data))
    return buf.getvalue()


def main():
    binary, arch, path, out = sys.argv[1:5]
    prog = open(binary, "rb").read()
    if prog[:4] != b"\x7fELF":
        sys.exit(f"{binary} is not a program")
    path = path.lstrip("/")
    dirs = ["dev/", "etc/", "proc/", "run/", "sys/", "tmp/"]
    parts = path.split("/")[:-1]
    for i in range(len(parts)):
        d = "/".join(parts[: i + 1]) + "/"
        if d not in dirs:
            dirs.append(d)
    entries = [(d, None, 0o1777 if d == "tmp/" else 0o755) for d in sorted(dirs)]
    entries += [("etc/hosts", b"", 0o644), ("etc/resolv.conf", b"", 0o644), (path, prog, 0o755)]
    layer = tar_bytes(entries)
    ld = hashlib.sha256(layer).hexdigest()
    config = json.dumps({"architecture": arch, "os": "linux",
                         "config": {"Cmd": ["/" + path], "WorkingDir": "/"},
                         "rootfs": {"type": "layers", "diff_ids": ["sha256:" + ld]}}, separators=(",", ":")).encode()
    cd = hashlib.sha256(config).hexdigest()
    manifest = json.dumps({"schemaVersion": 2, "mediaType": "application/vnd.oci.image.manifest.v1+json",
                           "config": {"mediaType": "application/vnd.oci.image.config.v1+json", "digest": "sha256:" + cd, "size": len(config)},
                           "layers": [{"mediaType": "application/vnd.oci.image.layer.v1.tar", "digest": "sha256:" + ld, "size": len(layer)}]},
                          separators=(",", ":")).encode()
    md = hashlib.sha256(manifest).hexdigest()
    index = json.dumps({"schemaVersion": 2, "manifests": [{"mediaType": "application/vnd.oci.image.manifest.v1+json", "digest": "sha256:" + md,
                                                          "size": len(manifest), "annotations": {"org.opencontainers.image.ref.name": "image"},
                                                          "platform": {"architecture": arch, "os": "linux"}}]}, separators=(",", ":")).encode()
    archive = tar_bytes([("oci-layout", b'{"imageLayoutVersion":"1.0.0"}', 0o644), ("index.json", index, 0o644),
                         ("blobs/", None, 0o755), ("blobs/sha256/", None, 0o755),
                         ("blobs/sha256/" + ld, layer, 0o644), ("blobs/sha256/" + cd, config, 0o644), ("blobs/sha256/" + md, manifest, 0o644)])
    open(out, "wb").write(archive)


if __name__ == "__main__":
    main()
