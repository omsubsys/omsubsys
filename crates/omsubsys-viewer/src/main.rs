#![cfg_attr(windows, windows_subsystem = "windows")]

use omsubsys_viewer::{CliAction, USAGE, parse_args, run};
use std::io::Write;
use std::process::ExitCode;

/// Writes CLI output without panicking when the GUI-subsystem process has no
/// stdout/stderr handle (the usual case when launched from Explorer).
fn write_stdout(text: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

fn write_stderr(text: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(text.as_bytes());
    let _ = stderr.flush();
}

fn main() -> ExitCode {
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned());
    match parse_args(args) {
        Ok(CliAction::Help) => {
            write_stdout(USAGE);
            ExitCode::SUCCESS
        }
        Ok(CliAction::Version) => {
            write_stdout(&format!("omsubsys-viewer {}\n", env!("CARGO_PKG_VERSION")));
            ExitCode::SUCCESS
        }
        Ok(CliAction::Run(options)) => match run(options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                write_stderr(&format!("omsubsys-viewer: {error}\n"));
                ExitCode::from(1)
            }
        },
        Err(error) => {
            write_stderr(&format!("omsubsys-viewer: {error}\n\n{USAGE}"));
            ExitCode::from(2)
        }
    }
}
