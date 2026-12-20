//! Local VM runtime: preparing, starting, polling and first-time setup.
use super::{Machines, connect::Operation};
use crate::{
    config::{self, Host},
    machine_store::{Machine, MachineConnection, VmSpecs},
    remote::{self},
    vm_run::{self, VmRun},
};
use std::{
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{Receiver, TryRecvError},
};

pub(super) struct RuntimePreparation {
    pub(super) installer: Receiver<Result<PathBuf, String>>,
    pub(super) queued: HashMap<u16, Machine>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum VmState {
    External,
    Stopped,
    Starting,
    Running,
}

impl Machines {
    pub(super) fn prepare_new_vm(&mut self, machine: Machine, mut password: Vec<u8>) {
        if !remote::can_install_agent() {
            password.fill(0);
            self.error(
                "Automatic setup needs the bundled bridge agent or an x11-bridge source checkout.",
            );
            return;
        }
        let result = machine
            .vm_storage(config::platform(), &self.vm_data_directory.join("VMs"))
            .and_then(|workspace| {
                let workspace = workspace.ok_or("Automatic setup requires a new VM workspace.")?;
                Ok((workspace, machine.host()?))
            });
        match result {
            Ok((workspace, host)) => {
                let Host::LocalVm { port, user, .. } = &host else {
                    unreachable!("automatic setup is only available for VMs");
                };
                let provision = vm_run::prepare_vm(
                    self.vm_data_directory.clone(),
                    workspace,
                    machine.name,
                    user.clone(),
                    *port,
                    password,
                );
                self.pending = Some((host, Operation::PreparingVm(provision)));
                self.message("Preparing the Omarchy disk and guest account…");
                self.update_controls();
            }
            Err(error) => {
                password.fill(0);
                self.error(&error);
            }
        }
    }

    pub fn open_selected_vm(&mut self) {
        if self.pending.is_some() || self.confirming_removal || !vm_supported() {
            return;
        }
        let Some(machine) = self.selected() else {
            return;
        };
        let MachineConnection::Vm { port, .. } = machine.connection else {
            return;
        };
        if self.vm_state(&machine) != Some(VmState::Stopped) || self.vms.contains_key(&port) {
            return;
        }
        if !self.details {
            self.show_selected_details();
        }
        match machine.vm_storage(config::platform(), &self.vm_data_directory.join("VMs")) {
            Ok(Some(workspace)) if workspace.join("shell/disk.img").is_file() => {}
            Ok(Some(_)) => {
                match self.selected_host() {
                    Ok(_) => {
                        if let Some(machine) = self.selected() {
                            self.prepare_new_vm(machine, Vec::new());
                        }
                    }
                    Err(error) => self.message(&error),
                }
                return;
            }
            Ok(None) => return self.message("Start the external VM, then click Connect."),
            Err(error) => return self.message(&error),
        }

        let preparation = self.runtime.get_or_insert_with(|| RuntimePreparation {
            installer: vm_run::prepare_runtime(self.vm_data_directory.join("Runtime")),
            queued: HashMap::new(),
        });
        preparation.queued.insert(port, machine);
        self.message("Preparing the Omarchy runtime…");
        self.update_controls();
    }

    pub(super) fn poll_runtime(&mut self) {
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        let helper = match runtime.installer.try_recv() {
            Ok(Ok(helper)) => helper,
            Ok(Err(error)) => {
                if self
                    .selected_vm_port()
                    .is_some_and(|port| runtime.queued.contains_key(&port))
                {
                    self.error(&format!("{error} Click Start VM to retry."));
                    self.update_controls();
                }
                return;
            }
            Err(TryRecvError::Empty) => {
                self.runtime = Some(runtime);
                return;
            }
            Err(TryRecvError::Disconnected) => {
                if self
                    .selected_vm_port()
                    .is_some_and(|port| runtime.queued.contains_key(&port))
                {
                    self.error("Could not prepare the Omarchy runtime. Click Start VM to retry.");
                    self.update_controls();
                }
                return;
            }
        };
        let selected = self.selected_vm_port();
        for (port, machine) in runtime.queued {
            let specs = vm_specs(&machine);
            let result = machine
                .vm_storage(config::platform(), &self.vm_data_directory.join("VMs"))
                .and_then(|workspace| {
                    let workspace = workspace.ok_or("Missing VM workspace.")?;
                    VmRun::start(&helper, &machine.name, &workspace, port, &specs)
                });
            match result {
                Ok(run) => {
                    if selected == Some(port) {
                        self.message(run.message());
                    }
                    self.vms.insert(port, run);
                }
                Err(error) if selected == Some(port) => {
                    self.error(&format!("{error} Click Start VM to retry."));
                }
                Err(error) => eprintln!("{error}"),
            }
        }
        self.update_controls();
    }

    pub(super) fn selected_vm_port(&self) -> Option<u16> {
        match self.selected()?.connection {
            MachineConnection::Vm { port, .. } if self.editing.is_none() => Some(port),
            _ => None,
        }
    }

    pub(super) fn vm_state(&self, machine: &Machine) -> Option<VmState> {
        let MachineConnection::Vm {
            port, workspace, ..
        } = &machine.connection
        else {
            return None;
        };
        if workspace.is_none() {
            return Some(VmState::External);
        }
        if self.vms.get(port).is_some_and(VmRun::is_ready) {
            return Some(VmState::Running);
        }
        let starting = self.vms.contains_key(port)
            || self
                .runtime
                .as_ref()
                .is_some_and(|runtime| runtime.queued.contains_key(port))
            || matches!(&self.pending, Some((Host::LocalVm { port: pending, .. }, Operation::PreparingVm(_))) if pending == port);
        Some(if starting {
            VmState::Starting
        } else {
            VmState::Stopped
        })
    }

    pub(super) fn vm_setup_needed(&self, machine: &Machine) -> bool {
        match &machine.connection {
            MachineConnection::Vm {
                unattended,
                port,
                user,
                ..
            } => !unattended && self.verified_access.get(port) != Some(user),
            _ => false,
        }
    }

    pub(super) fn poll_vms(&mut self) {
        let active = self.selected_vm_port();
        let waiting = match &self.pending {
            Some((Host::LocalVm { port, .. }, Operation::WaitingForDesktop(_))) => Some(*port),
            _ => None,
        };
        let mut message = None;
        let mut setup_failed = false;
        self.vms.retain(|port, run| {
            let (changed, exited) = run.poll();
            if waiting == Some(*port) && exited {
                setup_failed = true;
                message = Some(run.message().to_owned());
            } else if (changed || exited) && active == Some(*port) && waiting != Some(*port) {
                message = Some(run.message().to_owned());
            }
            !exited
        });
        if setup_failed {
            self.pending = None;
            self.update_controls();
        }
        if let Some(message) = message {
            if self.pending.is_none() {
                if setup_failed {
                    self.error(&format!("{message} Click Start VM to retry."));
                } else {
                    self.message(&message);
                }
            }
            self.update_controls();
        }
    }

    pub fn setup_selected_vm(&mut self) {
        if self.pending.is_some() || self.confirming_removal {
            return;
        }
        let result = self.selected_host().and_then(|host| {
            let Host::LocalVm { user, port, .. } = host else {
                return Err("Select a VM first.".into());
            };
            start_vm_setup(&user, port)
        });
        match result {
            Ok(()) => self.message("Finish setup in Terminal, then return and click Connect."),
            Err(error) => self.message(&error),
        }
    }
}

pub(super) fn vm_specs(machine: &Machine) -> VmSpecs {
    match machine.connection {
        MachineConnection::Vm { specs, .. } => specs,
        MachineConnection::Remote { .. } => VmSpecs::default(),
    }
}

pub(super) fn vm_supported() -> bool {
    if !cfg!(target_arch = "aarch64") {
        return false;
    }
    objc2_foundation::NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion
        >= 15
}

fn open(args: &[impl AsRef<OsStr>]) -> Result<(), String> {
    let status = Command::new("/usr/bin/open")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if status.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&status.stderr).trim().into())
    }
}

fn shell_word(value: &Path) -> String {
    format!("'{}'", value.to_string_lossy().replace('\'', "'\\''"))
}

fn start_vm_setup(user: &str, port: u16) -> Result<(), String> {
    use std::{
        fs,
        io::Write,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    };

    let app = std::env::current_exe().map_err(|e| e.to_string())?;
    let script = remote::resource("local-vm")
        .or_else(|| {
            app.ancestors()
                .map(|p| p.join("scripts/local-vm"))
                .find(|p| p.is_file())
        })
        .ok_or("Could not find the VM setup script.")?;

    // Terminal opens an executable command file with its own TTY for SSH and sudo.
    let dir = std::env::temp_dir().join(format!(
        "omarchy-launchpad-{}",
        remote::token().map_err(|e| e.to_string())?
    ));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let command = dir.join("Set up Omarchy.command");
    let result = (|| -> Result<(), String> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&command)
            .map_err(|e| e.to_string())?;
        writeln!(file, "#!/bin/bash\nrm -f -- \"$0\"\nrmdir -- \"$(dirname -- \"$0\")\"\n/bin/bash {} provision {} {port} {}\nresult=$?\nif [ \"$result\" -ne 0 ]; then read -r -p 'Setup failed. Press Return to close. '; fi\nexit \"$result\"",
            shell_word(&script), shell_word(Path::new(user)), shell_word(&app))
            .map_err(|e| e.to_string())?;
        drop(file);
        open(&[
            "-a",
            "Terminal",
            command.to_str().ok_or("Invalid Terminal command path.")?,
        ])
    })();
    if result.is_err() {
        let _ = fs::remove_file(&command);
        let _ = fs::remove_dir(&dir);
    }
    result
}
