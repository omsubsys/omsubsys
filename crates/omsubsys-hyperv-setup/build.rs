//! Embed the requireAdministrator manifest into the Windows helper binary.
//!
//! The helper also checks its own elevation at runtime and fails closed, so a
//! binary built without this manifest still refuses to run privileged actions
//! unelevated. Authenticode signing happens later in the release pipeline.

fn main() {
    println!("cargo:rerun-if-changed=hyperv-helper.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("hyperv-helper.manifest");
    println!("cargo:rustc-link-arg-bin=omsubsys-hyperv-helper=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bin=omsubsys-hyperv-helper=/MANIFESTINPUT:{}",
        manifest.display()
    );
}
