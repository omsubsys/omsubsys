//! Embed a requireAdministrator UAC manifest into the Windows helper binary.
//!
//! The helper also checks its own elevation at runtime and fails closed, so a
//! binary built without this manifest still refuses to run privileged actions
//! unelevated. Authenticode signing happens later in the release pipeline.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    println!("cargo:rustc-link-arg-bin=omsubsys-hyperv-helper=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bin=omsubsys-hyperv-helper=/MANIFESTUAC:level='requireAdministrator' uiAccess='false'"
    );
}
