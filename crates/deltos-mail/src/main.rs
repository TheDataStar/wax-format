//! `deltos-mail [--listen ADDR] [--data DIR]` serves Email;
//! `deltos-mail check [ADDR]` is the container's health check (`docs/mail.md`).

use std::path::PathBuf;
use std::process::ExitCode;

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("check") {
        let addr = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "127.0.0.1:8101".into());
        return if deltos_mail::check(&addr).await {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let mut listen = "0.0.0.0:8101".to_string();
    let mut data = PathBuf::from("/data");
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let v = it.next();
        match (a.as_str(), v) {
            ("--listen", Some(v)) => listen = v,
            ("--data", Some(v)) => data = PathBuf::from(v),
            (other, _) => {
                eprintln!("deltos-mail: unknown or incomplete argument {other:?}");
                return ExitCode::from(2);
            }
        }
    }
    let Ok(listen) = listen.parse() else {
        eprintln!("deltos-mail: --listen must be an address and port");
        return ExitCode::from(2);
    };
    // damaged data stops Email with 65, which is not restarted
    // (docs/box-radio-and-boot.md §2.2)
    let store = match deltos_mail::store::Store::open(&data) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("deltos-mail: the data cannot be used: {e:?}");
            return ExitCode::from(65);
        }
    };
    match deltos_mail::serve(deltos_mail::Mail::new(store), listen).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("deltos-mail: {e}");
            ExitCode::FAILURE
        }
    }
}
