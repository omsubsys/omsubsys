//! UAC helper for one-time Hyper-V setup.

fn main() {
    let code = omsubsys_hyperv_setup::run_native_helper(std::env::args_os().skip(1));
    std::process::exit(code);
}
