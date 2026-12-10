//! `deltos-media-door [--listen ADDR] [--jellyfin HOST:PORT] [--state DIR] [--media DIR]`
//! serves the door; `deltos-media-door check [ADDR]` is the container's
//! health check (`docs/media-hub.md` §3).

use std::path::PathBuf;
use std::process::ExitCode;

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("check") {
        let addr = args.get(1).cloned().unwrap_or_else(|| "127.0.0.1:8096".into());
        return if deltos_media_door::check(&addr).await { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    let mut listen = "0.0.0.0:8096".to_string();
    let mut jellyfin = "jellyfin:8096".to_string();
    let mut state = PathBuf::from("/door");
    let mut media: Option<PathBuf> = None;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let v = it.next();
        match (a.as_str(), v) {
            ("--listen", Some(v)) => listen = v,
            ("--jellyfin", Some(v)) => jellyfin = v,
            ("--state", Some(v)) => state = PathBuf::from(v),
            ("--media", Some(v)) => media = Some(PathBuf::from(v)),
            (other, _) => {
                eprintln!("deltos-media-door: unknown or incomplete argument {other:?}");
                return ExitCode::from(2);
            }
        }
    }
    let Ok(listen) = listen.parse() else {
        eprintln!("deltos-media-door: --listen must be an address and port");
        return ExitCode::from(2);
    };
    let jf = deltos_media_door::Jellyfin { addr: jellyfin };
    let door = match media {
        Some(m) => deltos_media_door::Door::with_media(jf, state, m),
        None => deltos_media_door::Door::new(jf, state),
    };
    match deltos_media_door::serve(door, listen).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("deltos-media-door: {e}");
            ExitCode::FAILURE
        }
    }
}
