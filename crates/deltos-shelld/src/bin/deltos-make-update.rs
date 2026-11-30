//! Make a signed DeltOS system update (`docs/shelld.md` §3.5): a tar of
//! `release.json` and every program in [`PROGRAMS`] under `bin/`, with its
//! minisign signature beside it. The release process's tool; never on a box.
//!
//!   deltos-make-update --bin-dir target/release --version 0.2.0 \
//!       [--notes-file NOTES.txt] --key update.key -o deltos-0.2.0.deltos-update
//!   deltos-make-update --new-key update.key update.pub   (a key with no password, for tests)

use std::io::Cursor;
use std::path::PathBuf;

use clap::Parser;
use deltos_shelld::updates::{parse_version, Release, PROGRAMS, SIG_SUFFIX, SUFFIX};

#[derive(Parser)]
#[command(name = "deltos-make-update", about = "Make a signed DeltOS system update")]
struct Args {
    /// Make a keypair with no password at SECRET PUBLIC, and nothing else.
    #[arg(long, num_args = 2, value_names = ["SECRET", "PUBLIC"])]
    new_key: Option<Vec<PathBuf>>,
    #[arg(long)]
    bin_dir: Option<PathBuf>,
    #[arg(long)]
    version: Option<String>,
    /// What changed, in plain words (at most 4000 characters).
    #[arg(long)]
    notes_file: Option<PathBuf>,
    /// The update key's secret half.
    #[arg(long)]
    key: Option<PathBuf>,
    #[arg(short, long)]
    out: Option<PathBuf>,
}

fn main() {
    if let Err(e) = run(Args::parse()) {
        eprintln!("deltos-make-update: {e}");
        std::process::exit(1);
    }
}

fn run(a: Args) -> Result<(), String> {
    if let Some(k) = a.new_key {
        return wax_builder::sign::write_unencrypted_keypair(&k[0], &k[1]).map_err(|e| e.to_string());
    }
    fn need<T>(o: Option<T>, f: &str) -> Result<T, String> {
        o.ok_or_else(|| format!("--{f} is required"))
    }
    let (bin, version, key, out) = (need(a.bin_dir, "bin-dir")?, need(a.version, "version")?, need(a.key, "key")?, need(a.out, "out")?);
    if parse_version(&version).is_none() {
        return Err(format!("--version {version:?} is not MAJOR.MINOR.PATCH"));
    }
    if !out.to_string_lossy().ends_with(SUFFIX) {
        return Err(format!("the file name must end {SUFFIX}"));
    }
    let notes = match a.notes_file {
        Some(p) => std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?.trim().to_string(),
        None => String::new(),
    };
    let release = serde_json::to_vec_pretty(&Release { schema: 1, version, notes }).unwrap();
    let mut t = tar::Builder::new(Vec::new());
    let mut add = |name: &str, data: &[u8], mode: u32| -> Result<(), String> {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(mode);
        h.set_mtime(0);
        h.set_cksum();
        t.append_data(&mut h, name, data).map_err(|e| e.to_string())
    };
    add("release.json", &release, 0o644)?;
    for p in PROGRAMS {
        let f = bin.join(p);
        let data = std::fs::read(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        add(&format!("bin/{p}"), &data, 0o755)?;
    }
    let bytes = t.into_inner().map_err(|e| e.to_string())?;
    let sk = wax_builder::sign::load_secret_key(&key).map_err(|e| e.to_string())?;
    let sig = minisign::sign(None, &sk, Cursor::new(&bytes), None, None).map_err(|e| format!("signing: {e}"))?;
    std::fs::write(&out, &bytes).map_err(|e| format!("{}: {e}", out.display()))?;
    let sig_path = PathBuf::from(format!("{}{SIG_SUFFIX}", out.display()));
    std::fs::write(&sig_path, sig.into_string()).map_err(|e| format!("{}: {e}", sig_path.display()))?;
    println!("{} ({} bytes) and {}", out.display(), bytes.len(), sig_path.display());
    Ok(())
}
