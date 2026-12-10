#!/usr/bin/env python3
"""Fetch one architecture of a public image from a registry, by digest, into
an OCI archive a DeltOS add-on bundle carries (docs/addon-platform.md §5).

    fetch-image.py REPO@sha256:INDEX ARCH OUT.oci.tar
    fetch-image.py --resolve REPO:TAG          print the tag's index digest

REPO is a Docker Hub name (jellyfin/jellyfin). ARCH is the OCI architecture
(arm64, amd64). The index digest is the pin: the manifest it lists for ARCH,
the config and every layer are checked against their digests as they come.
The manifest is rewritten with OCI media types (same config, same layers,
so the same image) and named `image` inside the archive.

Run on the machine that builds bundles, never on a box: a box pulls nothing.
Needs only Python 3; honours HTTPS_PROXY and SSL_CERT_FILE.
"""
import hashlib, io, json, os, sys, tarfile, tempfile, urllib.request

REG = "https://registry-1.docker.io"
INDEX_TYPES = ["application/vnd.oci.image.index.v1+json", "application/vnd.docker.distribution.manifest.list.v2+json"]
MANIFEST_TYPES = ["application/vnd.oci.image.manifest.v1+json", "application/vnd.docker.distribution.manifest.v2+json"]
TO_OCI = {
    "application/vnd.docker.image.rootfs.diff.tar.gzip": "application/vnd.oci.image.layer.v1.tar+gzip",
    "application/vnd.docker.container.image.v1+json": "application/vnd.oci.image.config.v1+json",
}


def token(repo):
    u = f"https://auth.docker.io/token?service=registry.docker.io&scope=repository:{repo}:pull"
    with urllib.request.urlopen(u, timeout=60) as r:
        return json.load(r)["token"]


def get(repo, tok, kind, ref, accept=None):
    req = urllib.request.Request(f"{REG}/v2/{repo}/{kind}/{ref}", headers={"Authorization": f"Bearer {tok}"})
    if accept:
        req.add_header("Accept", ", ".join(accept))
    return urllib.request.urlopen(req, timeout=300)


def fetch_bytes(repo, tok, kind, digest, accept=None):
    with get(repo, tok, kind, digest, accept) as r:
        b = r.read()
    if "sha256:" + hashlib.sha256(b).hexdigest() != digest:
        sys.exit(f"{digest}: the registry sent something else")
    return b


def fetch_blob_to(repo, tok, digest, path):
    h = hashlib.sha256()
    with get(repo, tok, "blobs", digest) as r, open(path, "wb") as f:
        while True:
            c = r.read(1 << 20)
            if not c:
                break
            h.update(c)
            f.write(c)
    if "sha256:" + h.hexdigest() != digest:
        sys.exit(f"{digest}: the registry sent something else")


def resolve(ref):
    repo, tag = ref.rsplit(":", 1)
    tok = token(repo)
    req = urllib.request.Request(f"{REG}/v2/{repo}/manifests/{tag}", method="HEAD",
                                 headers={"Authorization": f"Bearer {tok}", "Accept": ", ".join(INDEX_TYPES)})
    with urllib.request.urlopen(req, timeout=60) as r:
        print(r.headers["Docker-Content-Digest"])


def main():
    if sys.argv[1:2] == ["--resolve"]:
        return resolve(sys.argv[2])
    ref, arch, out = sys.argv[1:4]
    repo, index_digest = ref.split("@")
    tok = token(repo)
    index = json.loads(fetch_bytes(repo, tok, "manifests", index_digest, INDEX_TYPES))
    m = [x for x in index["manifests"] if x.get("platform", {}).get("architecture") == arch and x.get("platform", {}).get("os") == "linux"]
    if len(m) != 1:
        sys.exit(f"{ref}: {len(m)} manifests for linux/{arch}")
    manifest = json.loads(fetch_bytes(repo, tok, "manifests", m[0]["digest"], MANIFEST_TYPES))
    with tempfile.TemporaryDirectory() as tmp:
        blobs = []
        cfg = manifest["config"]
        cfg_bytes = fetch_bytes(repo, tok, "blobs", cfg["digest"])
        if json.loads(cfg_bytes).get("architecture") != arch:
            sys.exit(f"{ref}: the {arch} manifest's config says another architecture")
        for i, l in enumerate(manifest["layers"]):
            p = os.path.join(tmp, f"l{i}")
            fetch_blob_to(repo, tok, l["digest"], p)
            blobs.append((l["digest"], p))
            print(f"layer {i + 1}/{len(manifest['layers'])}: {l['size']} bytes", file=sys.stderr)
        oci = {
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {"mediaType": TO_OCI.get(cfg["mediaType"], cfg["mediaType"]), "digest": cfg["digest"], "size": cfg["size"]},
            "layers": [{"mediaType": TO_OCI.get(l["mediaType"], l["mediaType"]), "digest": l["digest"], "size": l["size"]} for l in manifest["layers"]],
        }
        mb = json.dumps(oci, separators=(",", ":")).encode()
        md = "sha256:" + hashlib.sha256(mb).hexdigest()
        idx = json.dumps({"schemaVersion": 2, "manifests": [{
            "mediaType": oci["mediaType"], "digest": md, "size": len(mb),
            "annotations": {"org.opencontainers.image.ref.name": "image"},
            "platform": {"architecture": arch, "os": "linux"}}]}, separators=(",", ":")).encode()

        def add_bytes(t, name, b):
            ti = tarfile.TarInfo(name); ti.size = len(b); ti.mode = 0o644; ti.mtime = 1_790_000_000
            t.addfile(ti, io.BytesIO(b))

        def add_dir(t, name):
            ti = tarfile.TarInfo(name); ti.type = tarfile.DIRTYPE; ti.mode = 0o755; ti.mtime = 1_790_000_000
            t.addfile(ti)

        with tarfile.open(out + ".part", "w", format=tarfile.GNU_FORMAT) as t:
            add_bytes(t, "oci-layout", b'{"imageLayoutVersion":"1.0.0"}')
            add_bytes(t, "index.json", idx)
            add_dir(t, "blobs/"); add_dir(t, "blobs/sha256/")
            add_bytes(t, "blobs/sha256/" + md[7:], mb)
            add_bytes(t, "blobs/sha256/" + cfg["digest"][7:], cfg_bytes)
            seen = set()
            for d, p in blobs:
                if d in seen:
                    continue
                seen.add(d)
                ti = tarfile.TarInfo("blobs/sha256/" + d[7:]); ti.size = os.path.getsize(p); ti.mode = 0o644; ti.mtime = 1_790_000_000
                with open(p, "rb") as f:
                    t.addfile(ti, f)
        os.replace(out + ".part", out)
    print(json.dumps({"image": ref, "arch": arch, "manifest": m[0]["digest"], "config": cfg["digest"]}))


if __name__ == "__main__":
    main()
