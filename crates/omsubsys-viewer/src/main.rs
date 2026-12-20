#![cfg_attr(windows, windows_subsystem = "windows")]

use omsubsys_viewer::{CliAction, USAGE, parse_args, run};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned());
    match parse_args(args) {
        Ok(CliAction::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(CliAction::Version) => {
            println!("omsubsys-viewer {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Ok(CliAction::Run(options)) => match run(options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("omsubsys-viewer: {error}");
                ExitCode::from(1)
            }
        },
        Err(error) => {
            eprintln!("omsubsys-viewer: {error}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
