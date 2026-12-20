//! Small one-shot elevated setup helper.
//!
//! Accepts only the fixed flags `--status`, `--enable-hyperv`, `--grant-user`
//! or `--setup`. Checks elevation itself and fails closed with structured exit
//! codes. The launcher remains unelevated and launches this binary through
//! UAC with one fixed flag.

fn main() {
    let code = omsubsys_hyperv_setup::run_native_helper(std::env::args_os().skip(1));
    std::process::exit(code);
}
