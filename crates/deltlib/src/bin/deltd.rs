//! `deltd` — serves every installed pack and the Library API.
//!
//! There is no anonymous mode: an identity source is required, either the
//! live register (`--identity-socket`, deltos-identityd) or, for development
//! only, a fixed table (`--dev-sessions`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use deltlib::{router, AppState, Catalog, Identity, IdentitydLink, Library, StaticIdentity};

#[derive(Parser)]
#[command(name = "deltd", about = "Serve every installed .wax pack and the deltd API v1")]
struct Args {
    /// The packs directory (contract §10: /var/lib/deltos/packs/).
    #[arg(long, default_value = "/var/lib/deltos/packs")]
    packs: PathBuf,
    /// The catalog directory, which holds the pack-hostname table
    /// (contract §10: /var/lib/deltos/b4/).
    #[arg(long, default_value = "/var/lib/deltos/b4")]
    catalog_dir: PathBuf,
    /// deltd's own state directory, which holds each person's bookmarks,
    /// highlights, lists and history in personal.sqlite (contract §10:
    /// /var/lib/deltos/deltd/, answered 2026-11-27).
    #[arg(long, default_value = "/var/lib/deltos/deltd")]
    state_dir: PathBuf,
    /// The WebOS hostname under deltos.lan (contract §8: home.deltos.lan).
    #[arg(long)]
    webos_host: String,
    /// Address to listen on.
    #[arg(long, default_value = "0.0.0.0:80")]
    listen: SocketAddr,
    /// deltos-identityd's socket: the live register of people and sign-ins.
    #[arg(long, conflicts_with = "dev_sessions", required_unless_present = "dev_sessions")]
    identity_socket: Option<PathBuf>,
    /// deltos-shelld's socket, for the admin endpoints (deltd API §6.8).
    /// Without it every admin endpoint answers admin_unavailable.
    #[arg(long)]
    shelld_socket: Option<PathBuf>,
    /// The box's capability record (contract §9), shown in `GET /status`.
    #[arg(long, default_value = "/var/lib/deltos/capability.json")]
    capability: PathBuf,
    /// deltos-healthd's history (Track F §6), shown in Box settings.
    #[arg(long, default_value = "/var/lib/deltos/health/health.sqlite")]
    health_db: PathBuf,
    /// When the box was last backed up (docs/box-backup.md §7).
    #[arg(long, default_value = "/var/lib/deltos/last-backup/stamp.json")]
    backup_stamp: PathBuf,
    /// Which host each running add-on answers on, written by
    /// deltos-shelld (docs/addon-platform.md §8).
    #[arg(long, default_value = "/etc/deltos/addon-routes.json")]
    addon_routes: PathBuf,
    /// DEVELOPMENT ONLY: a fixed table of sessions and pack partitions, with
    /// no sign-in at all.
    #[arg(long)]
    dev_sessions: Option<PathBuf>,
    /// Also listen for HTTPS here (managed devices and the kiosk; contract
    /// §16). Needs --tls-cert-dir.
    #[arg(long, requires = "tls_cert_dir")]
    tls_listen: Option<SocketAddr>,
    /// The box's two certificates: deltos.lan.crt/.key and
    /// deltos-packs.lan.crt/.key (contract §8). If neither certificate is
    /// there yet, deltd serves plain HTTP only and says so; a pair that is
    /// there but broken stops it.
    #[arg(long, requires = "tls_listen")]
    tls_cert_dir: Option<PathBuf>,
    /// Readers kept open per pack (each is one open file and a small cache).
    #[arg(long, default_value_t = 2)]
    readers_per_pack: usize,
    /// How often the packs directory is rescanned for new, updated or
    /// removed packs.
    #[arg(long, default_value_t = 5)]
    rescan_seconds: u64,
    /// Answer phones' "is there internet?" checks (docs/box-network-plan.md
    /// section 6). Set it exactly when the box's DNS sends those hosts here,
    /// i.e. on a hotspot without internet sharing.
    #[arg(long)]
    answer_connectivity_checks: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a = Args::parse();
    if !a.webos_host.ends_with(".deltos.lan") {
        return Err("--webos-host must be a name under deltos.lan (contract §8)".into());
    }
    std::fs::create_dir_all(&a.catalog_dir)?;
    // Damaged data is not a restart case (Track E §23.5): the catalog is what
    // every pack's address comes from, so deltd stops without it and says
    // to restore; personal data and paired boxes are run without, and
    // `GET /status` says so.
    let catalog_path = a.catalog_dir.join("deltd-pack-hostnames.sqlite");
    if let Some(why) = deltlib::selfcheck::damage(&catalog_path) {
        deltos_supervise::exit_data_damaged("deltd", &catalog_path, &why);
    }
    let catalog = Catalog::open(&catalog_path)?;
    let mut damaged: Vec<String> = Vec::new();
    let lib = Arc::new(Library::new(&a.packs, catalog, a.readers_per_pack));
    std::fs::create_dir_all(&a.state_dir)?;
    let personal_path = a.state_dir.join(deltlib::personal::PERSONAL_DB);
    let personal = match deltlib::selfcheck::damage(&personal_path) {
        Some(why) => {
            eprintln!(
                "deltd: {} is damaged ({why}): bookmarks, notes, lists and history are off until the box's last backup is restored",
                personal_path.display()
            );
            damaged.push("personal".to_string());
            None
        }
        None => Some(Arc::new(deltlib::personal::Store::open(&personal_path)?)),
    };
    let r = lib.refresh()?;
    eprintln!("deltd: {} packs, {} damaged", r.added.len(), r.damaged.len());
    let ident: Arc<dyn Identity> = match (&a.identity_socket, &a.dev_sessions) {
        (Some(sock), _) => {
            eprintln!("deltd: people and sign-in from deltos-identityd at {}", sock.display());
            Arc::new(IdentitydLink::new(sock))
        }
        (None, Some(dev)) => {
            eprintln!("deltd: WARNING using development sessions from {}", dev.display());
            Arc::new(StaticIdentity::load(dev)?)
        }
        (None, None) => unreachable!("clap requires one"),
    };
    let tls = match &a.tls_cert_dir {
        Some(d) if !d.join("deltos.lan.crt").exists() && !d.join("deltos-packs.lan.crt").exists() => {
            eprintln!(
                "deltd: HTTPS off: no certificates in {} yet, so teachers and admins cannot sign in (docs/identityd.md §6)",
                d.display()
            );
            None
        }
        Some(d) => Some(deltlib::tls::acceptor(d)?),
        None => None,
    };

    // pairing needs the box's own certificates: it proves which box this is
    let fleet_path = a.state_dir.join(deltlib::fleet::FLEET_DB);
    let fleet_damage = deltlib::selfcheck::damage(&fleet_path);
    if let Some(why) = &fleet_damage {
        eprintln!("deltd: {} is damaged ({why}): other boxes are off until the box's last backup is restored", fleet_path.display());
        damaged.push("fleet".to_string());
    }
    let fleet = match (&a.tls_cert_dir, &tls) {
        _ if fleet_damage.is_some() => None,
        (Some(d), Some(_)) => Some(Arc::new(deltlib::fleet::Fleet::open(
            &a.state_dir.join(deltlib::fleet::FLEET_DB),
            d,
            &a.webos_host,
            &a.state_dir,
        )?)),
        _ => None,
    };

    let bg = Arc::clone(&lib);
    let every = Duration::from_secs(a.rescan_seconds.max(1));
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(every).await;
            let l = Arc::clone(&bg);
            match tokio::task::spawn_blocking(move || l.refresh()).await {
                Ok(Ok(r)) if r.added.len() + r.updated.len() + r.removed.len() > 0 => eprintln!(
                    "deltd: packs added {:?}, updated {:?}, removed {:?}",
                    r.added, r.updated, r.removed
                ),
                Ok(Err(e)) => eprintln!("deltd: rescan failed: {e}"),
                _ => {}
            }
        }
    });

    // the box's people for add-ons that asked for them (docs/messages.md §2.1)
    let addons = Arc::new(deltlib::addonproxy::Addons::new(Some(a.addon_routes.clone())));
    tokio::spawn(deltlib::addonbridge::keep_directories(Arc::clone(&addons), Arc::clone(&ident), a.webos_host.clone()));

    let app = router(
        AppState::new(lib, ident, &a.webos_host)
            .with_connectivity_checks(a.answer_connectivity_checks)
            .with_https(tls.is_some())
            .with_personal(personal)
            .with_damaged(damaged)
            .with_fleet(fleet)
            .with_shell(a.shelld_socket.as_ref().map(|s| Arc::new(deltlib::admin::ShelldLink::new(s)) as Arc<dyn deltlib::admin::Shell>))
            .with_capability(Some(a.capability.clone()))
            .with_health(Some(a.health_db.clone()))
            .with_backup_stamp(Some(a.backup_stamp.clone()))
            .with_addons(addons)
            .with_ca_cert(a.tls_cert_dir.as_ref().map(|d| d.join("ca.crt"))),
    );
    let listener = tokio::net::TcpListener::bind(a.listen).await?;
    eprintln!("deltd: listening on {} for {}", a.listen, a.webos_host);
    let plain = tokio::spawn(deltlib::tls::serve(listener, app.clone(), None));
    let secure = match (a.tls_listen, tls) {
        (Some(addr), Some(acc)) => {
            let l = tokio::net::TcpListener::bind(addr).await?;
            eprintln!("deltd: listening for HTTPS on {addr}");
            Some(tokio::spawn(deltlib::tls::serve(l, app, Some(acc))))
        }
        _ => None,
    };
    // ready (Type=notify), then watched: fed only while deltd answers its
    // own health check (system/apps/home.toml, Track E §23.5)
    deltos_supervise::notify("READY=1");
    let (me, host) = (deltlib::selfcheck::probe_address(a.listen), a.webos_host.clone());
    deltos_supervise::watchdog("deltd", move || deltlib::selfcheck::probe(me, &host, Duration::from_secs(10)));
    if let Some(secure) = secure {
        tokio::select! { r = plain => r??, r = secure => r?? }
    } else {
        plain.await??;
    }
    Ok(())
}
