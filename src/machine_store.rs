//! macOS facade over the shared machine profile model and storage.
use crate::config::platform;
use std::path::Path;

pub use omsubsys_core::machine::{HostSpecs, Machine, MachineConnection, VmSpecs, load, vm_host};

pub fn save(path: &Path, machines: &[Machine]) -> Result<(), String> {
    omsubsys_core::machine::save(platform(), path, machines)
}

pub fn create_vm(
    name: &str,
    specs: VmSpecs,
    saved: &[Machine],
    port_in_use: impl Fn(u16) -> bool,
) -> Result<Machine, String> {
    omsubsys_core::machine::create_vm(platform(), name, specs, saved, port_in_use)
}

/// What this Mac can give a VM. The runtime re-checks memory when it starts.
pub trait HostSpecsExt {
    fn detect(vm_root: &Path) -> Self;
}

impl HostSpecsExt for HostSpecs {
    fn detect(vm_root: &Path) -> Self {
        let memory = objc2_foundation::NSProcessInfo::processInfo().physicalMemory();
        let free_kib = vm_root
            .ancestors()
            .find(|path| path.exists())
            .and_then(|path| {
                std::process::Command::new("/bin/df")
                    .arg("-Pk")
                    .arg(path)
                    .output()
                    .ok()
            })
            .and_then(|out| {
                let out = String::from_utf8(out.stdout).ok()?;
                out.lines()
                    .nth(1)?
                    .split_whitespace()
                    .nth(3)?
                    .parse::<u64>()
                    .ok()
            })
            .unwrap_or(256 << 20);
        Self {
            cpus: std::thread::available_parallelism().map_or(4, |n| n.get() as u32),
            memory_gib: (memory >> 30) as u32,
            free_disk_gib: (free_kib >> 20) as u32,
        }
    }
}
