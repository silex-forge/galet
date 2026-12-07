//! Commande `cargo xtask` : automatisation du dépôt Silex.
#![forbid(unsafe_code)]

mod check;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("check") => check::run(),
        Some(other) => {
            eprintln!("commande inconnue : {other}");
            ExitCode::FAILURE
        }
        None => {
            eprintln!("usage : cargo xtask <check>");
            ExitCode::FAILURE
        }
    }
}
