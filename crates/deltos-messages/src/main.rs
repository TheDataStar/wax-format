//! `deltos-messages [--listen ADDR] [--data DIR]` serves Messages;
//! `deltos-messages check [ADDR]` is the container's health check (`docs/messages.md`).

use std::path::PathBuf;
use std::process::ExitCode;

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("check") {
        let addr = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "127.0.0.1:8100".into());
        return if deltos_messages::check(&addr).await {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let mut listen = "0.0.0.0:8100".to_string();
    let mut data = PathBuf::from("/data");
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let v = it.next();
        match (a.as_str(), v) {
            ("--listen", Some(v)) => listen = v,
            ("--data", Some(v)) => data = PathBuf::from(v),
            (other, _) => {
                eprintln!("deltos-messages: unknown or incomplete argument {other:?}");
                return ExitCode::from(2);
            }
        }
    }
    let Ok(listen) = listen.parse() else {
        eprintln!("deltos-messages: --listen must be an address and port");
        return ExitCode::from(2);
    };
    // damaged data stops Messages with 65, which is not restarted
    // (docs/box-radio-and-boot.md §2.2)
    let store = match deltos_messages::store::Store::open(&data) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("deltos-messages: the data cannot be used: {e:?}");
            return ExitCode::from(65);
        }
    };
    match deltos_messages::serve(deltos_messages::Messages::new(store), listen).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("deltos-messages: {e}");
            ExitCode::FAILURE
        }
    }
}
