//! TEST ONLY, for the emulated box (`system/tests/vm`): make a throwaway
//! add-on signing key and one signed add-on bundle whose single image is
//! made here from the box's own busybox, so the VM can install, run, heal,
//! stop and remove a real container through shelld as a real box will
//! (`docs/addon-platform.md`). Never part of an image: a real box trusts
//! only the project's add-on key, which nobody has made yet.
//!
//!   vm_test_addon OUTDIR BUSYBOX ARCH
//!     OUTDIR/addon.pub                          the throwaway public key
//!     OUTDIR/vmweb-0.1.0.deltos-addon(.minisig) the bundle
//!     OUTDIR/vmweb-0.2.0.deltos-addon(.minisig) its update: the page names
//!                                               its version
//!     OUTDIR/vmweb-0.3.0.deltos-addon(.minisig) a broken update: the server
//!                                               listens where its health check
//!                                               does not look, so it never
//!                                               passes and the box goes back
//!     OUTDIR/platform-0.1.0.deltos-addon(.minisig) the platform add-on it
//!                                               stands on, from its draft manifest
//!
//! ARCH is the OCI architecture of BUSYBOX (arm64 on the emulated box).
//!
//!   vm_test_addon OUTDIR BUSYBOX ARCH --sign BUNDLE...
//!     also signs each BUNDLE made elsewhere (the Video and music bundle,
//!     `system/addons/media-hub/build.sh`) with the same throwaway key,
//!     writing BUNDLE.minisig beside it

use std::path::PathBuf;

use sha2::{Digest, Sha256};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn tar_of(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    for (name, data, mode) in files {
        let mut h = tar::Header::new_gnu();
        if name.ends_with('/') {
            h.set_entry_type(tar::EntryType::Directory);
            h.set_size(0);
        } else {
            h.set_size(data.len() as u64);
        }
        h.set_mode(*mode);
        h.set_mtime(1_790_000_000);
        h.set_cksum();
        b.append_data(&mut h, name, *data).unwrap();
    }
    b.into_inner().unwrap()
}

/// An OCI image archive (image-layout in a tar) with one uncompressed layer.
fn oci_archive(busybox: &[u8], arch: &str, version: &str) -> Vec<u8> {
    let page = format!("<!doctype html><title>VM web</title><p>Served by a DeltOS add-on, version {version}.</p>\n");
    let layer = tar_of(&[
        ("bin/", b"", 0o755),
        ("bin/busybox", busybox, 0o755),
        ("www/", b"", 0o755),
        ("www/index.html", page.as_bytes(), 0o644),
    ]);
    let layer_d = hex(&Sha256::digest(&layer));
    let config = serde_json::to_vec(&serde_json::json!({
        "architecture": arch, "os": "linux",
        "config": {"WorkingDir": "/"},
        "rootfs": {"type": "layers", "diff_ids": [format!("sha256:{layer_d}")]},
    }))
    .unwrap();
    let config_d = hex(&Sha256::digest(&config));
    let manifest = serde_json::to_vec(&serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {"mediaType": "application/vnd.oci.image.config.v1+json", "digest": format!("sha256:{config_d}"), "size": config.len()},
        "layers": [{"mediaType": "application/vnd.oci.image.layer.v1.tar", "digest": format!("sha256:{layer_d}"), "size": layer.len()}],
    }))
    .unwrap();
    let manifest_d = hex(&Sha256::digest(&manifest));
    let index = serde_json::to_vec(&serde_json::json!({
        "schemaVersion": 2,
        "manifests": [{"mediaType": "application/vnd.oci.image.manifest.v1+json", "digest": format!("sha256:{manifest_d}"), "size": manifest.len(),
                       "annotations": {"org.opencontainers.image.ref.name": "web"}}],
    }))
    .unwrap();
    let (l, c, m) = (format!("blobs/sha256/{layer_d}"), format!("blobs/sha256/{config_d}"), format!("blobs/sha256/{manifest_d}"));
    tar_of(&[
        ("oci-layout", br#"{"imageLayoutVersion":"1.0.0"}"#, 0o644),
        ("index.json", &index, 0o644),
        ("blobs/", b"", 0o755),
        ("blobs/sha256/", b"", 0o755),
        (&l, &layer, 0o644),
        (&c, &config, 0o644),
        (&m, &manifest, 0o644),
    ])
}

const PLATFORM: &str = include_str!("../../deltos-apps/addons/platform.toml");

const MANIFEST: &str = r#"schema = 1
id = "vmweb"
name = "VM web"
version = "VERSION"
kind = "addon"
summary = "A test add-on: one small web server."
licence = "GPL-2.0-only"
min_profile = "classroom"
depends = ["platform"]

[resources]
evidence = "measured"
min_ram_bytes = 16777216
min_storage_bytes = 4194304
arch = "any"
basis = "busybox httpd in the emulated ARM64 box"

[load]
evidence = "provisional"
peak_ram_bytes = 67108864
basis = "the memory guard for the test: room for the health check beside the server"

[run]
form = "compose"
entry = "compose.yaml"
listens = [{ port = 8080, proto = "tcp", bind = "loopback" }]

[reach]
host = "vmweb"
requires = ["vmweb.use"]

[[defines]]
name = "vmweb.use"
summary = "Open the test add-on"
seed_bundles = ["teacher"]

[sign_in]
method = "forward_auth"

[health]
probe = "compose"
target = "web"

[backup]
paths = ["/var/lib/deltos/apps/vmweb/"]
"#;

// a short check so that a frozen server is found in well under a minute
const COMPOSE: &str = r#"services:
  web:
    image: web
    command: ["/bin/busybox", "httpd", "-f", "-p", "LISTEN", "-h", "/www"]
    ports: ["8080"]
    healthcheck:
      test: ["CMD", "/bin/busybox", "wget", "-q", "-T", "3", "-O", "/dev/null", "http://127.0.0.1:8080/"]
      interval: 10s
      timeout: 5s
      retries: 2
      start_period: 5s
"#;

fn main() {
    // what shelld will check first, checked here so a mistake shows before the VM
    let manifest = |v: &str| MANIFEST.replace("VERSION", v);
    let compose = |listen: &str| COMPOSE.replace("LISTEN", listen);
    let m = deltos_apps::manifest::parse(&manifest("0.1.0")).expect("the test manifest");
    deltos_apps::compose::check(&compose("8080"), &["web".to_string()]).expect("the test compose file");
    assert_eq!(m.id, "vmweb");
    deltos_apps::manifest::parse(PLATFORM).expect("the platform manifest");

    let mut a = std::env::args().skip(1);
    let out = PathBuf::from(a.next().expect("OUTDIR"));
    let busybox = std::fs::read(a.next().expect("BUSYBOX")).expect("busybox");
    let arch = a.next().expect("ARCH");
    let sign_too: Vec<PathBuf> = match a.next().as_deref() {
        Some("--sign") => a.map(PathBuf::from).collect(),
        Some(x) => panic!("unknown argument {x}"),
        None => vec![],
    };
    std::fs::create_dir_all(&out).unwrap();
    let key = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    std::fs::write(out.join("addon.pub"), key.pk.to_box().unwrap().into_string()).unwrap();

    let vmweb = |version: &str, listen: &str| {
        let image = oci_archive(&busybox, &arch, version);
        tar_of(&[
            ("deltos-app.toml", manifest(version).as_bytes(), 0o644),
            ("compose.yaml", compose(listen).as_bytes(), 0o644),
            ("LICENCE", b"busybox: GPL-2.0-only\n", 0o644),
            ("images/", b"", 0o755),
            ("images/web.oci.tar", &image, 0o644),
        ])
    };
    let platform = tar_of(&[
        ("deltos-app.toml", PLATFORM.as_bytes(), 0o644),
        ("LICENCE", b"Podman: Apache-2.0\n", 0o644),
    ]);
    for (name, bytes) in [
        ("vmweb-0.1.0.deltos-addon", vmweb("0.1.0", "8080")),
        ("vmweb-0.2.0.deltos-addon", vmweb("0.2.0", "8080")),
        ("vmweb-0.3.0.deltos-addon", vmweb("0.3.0", "8081")),
        ("platform-0.1.0.deltos-addon", platform),
    ] {
        let file = out.join(name);
        std::fs::write(&file, &bytes).unwrap();
        let sig = minisign::sign(Some(&key.pk), &key.sk, std::io::Cursor::new(&bytes), None, None).unwrap();
        std::fs::write(format!("{}.minisig", file.display()), sig.into_string()).unwrap();
    }
    for file in sign_too {
        let f = std::fs::File::open(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let sig = minisign::sign(Some(&key.pk), &key.sk, std::io::BufReader::new(f), None, None).unwrap();
        std::fs::write(format!("{}.minisig", file.display()), sig.into_string()).unwrap();
    }
}
