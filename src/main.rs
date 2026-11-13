mod data;

use std::process::ExitCode;

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("--dump") => match data::Registry::bundled() {
            Ok(r) => {
                println!("{} actions / {} options", r.actions.len(), r.options.len());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("neoterm: {e}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("usage: neoterm --dump");
            ExitCode::from(2)
        }
    }
}
