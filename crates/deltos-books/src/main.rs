//! `deltos-books [--listen ADDR] [--books DIR] [--data DIR]` serves Books;
//! `deltos-books check [ADDR]` is the container's health check
//! (`docs/books.md`).

use std::path::PathBuf;
use std::process::ExitCode;

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("check") {
        let addr = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "127.0.0.1:8098".into());
        return if deltos_books::check(&addr).await {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let mut listen = "0.0.0.0:8098".to_string();
    let mut books = PathBuf::from("/books");
    let mut data = PathBuf::from("/data");
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let v = it.next();
        match (a.as_str(), v) {
            ("--listen", Some(v)) => listen = v,
            ("--books", Some(v)) => books = PathBuf::from(v),
            ("--data", Some(v)) => data = PathBuf::from(v),
            (other, _) => {
                eprintln!("deltos-books: unknown or incomplete argument {other:?}");
                return ExitCode::from(2);
            }
        }
    }
    let Ok(listen) = listen.parse() else {
        eprintln!("deltos-books: --listen must be an address and port");
        return ExitCode::from(2);
    };
    match deltos_books::serve(deltos_books::Books::new(books, data), listen).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("deltos-books: {e}");
            ExitCode::FAILURE
        }
    }
}
