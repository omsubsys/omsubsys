//! Checking, installing and connecting to the selected machine.
use super::{
    Machines,
    vm::{VmState, vm_specs},
};
use crate::{
    config::{Host, HostExt},
    machine_store::{self, MachineConnection},
    remote::{self, App, Catalogue, Task},
    vm_run::{self, VmRun},
};
use objc2::DefinedClass;
use std::{
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};

pub struct CatalogueCheck(Catalogue);

impl CatalogueCheck {
    pub fn start(host: &Host) -> Result<Self, String> {
        Ok(Self(Catalogue::start(host)?))
    }

    pub fn poll(&mut self) -> Option<Result<Vec<App>, String>> {
        self.0.poll().map(|result| {
            result.and_then(|apps| {
                if apps.is_empty() {
                    Err("No desktop apps found. Log in to Omarchy and try again.".into())
                } else {
                    Ok(apps)
                }
            })
        })
    }
}

pub(super) enum Operation {
    Checking(CatalogueCheck),
    Installing(Instant, Task<()>),
    PreparingVm(vm_run::PreparedVm),
    WaitingForDesktop(Receiver<Result<(), String>>),
}

impl Machines {
    pub(super) fn selected_host(&mut self) -> Result<Host, String> {
        let row = self.table.selectedRow() as usize;
        let mut machine = self.selected().ok_or("Select a machine first.")?;
        if let MachineConnection::Vm { user, port, .. } = &mut machine.connection {
            self.input.validateEditing();
            let entered = self.input.stringValue().to_string();
            let host = machine_store::vm_host(&entered, *port)?;
            if let Host::LocalVm { user: entered, .. } = &host
                && user != entered
            {
                user.clone_from(entered);
                let mut saved = self.rows.ivars().borrow().saved.clone();
                saved[row] = machine;
                self.store(saved)?;
                self.reload_rows();
            }
            return Ok(host);
        }
        machine.host()
    }

    pub fn connect_clicked(&mut self) {
        let row = self.table.clickedRow();
        if row >= 0 && self.pending.is_none() && self.editing.is_none() {
            self.select(row as usize);
            self.connect(false);
        }
    }

    pub fn connect(&mut self, install: bool) {
        if self.pending.is_some() || self.confirming_removal {
            return;
        }
        if let Some(state) = self
            .selected()
            .as_ref()
            .and_then(|machine| self.vm_state(machine))
        {
            match state {
                VmState::Stopped => return self.show_selected_details(),
                VmState::Starting => {
                    if !self.details {
                        self.show_selected_details();
                    }
                    return;
                }
                _ => {}
            }
        }
        let install = install
            || self
                .selected_vm_port()
                .is_some_and(|port| self.repair_agent.contains(&port));
        let result = self.selected_host().and_then(|host| {
            let operation = if install {
                Operation::Installing(Instant::now(), remote::install_agent(&host)?)
            } else {
                Operation::Checking(CatalogueCheck::start(&host)?)
            };
            Ok((host, operation))
        });
        self.details = true;
        match result {
            Ok((host, operation)) => {
                let action = if install && remote::guest_server::enabled() {
                    "Installing the bridge agent and guest server on"
                } else if install {
                    "Installing the bridge agent on"
                } else {
                    "Connecting to"
                };
                self.message(&format!("{action} {}…", host.name()));
                self.pending = Some((host, operation));
                self.update_controls();
            }
            Err(error) => {
                self.update_controls();
                self.error(&error);
            }
        }
    }

    pub fn tick(&mut self) -> Option<(Host, Vec<App>)> {
        if self.table.selectedRow() != self.selection {
            self.selection_changed();
        }
        self.poll_runtime();
        if !self.vms.is_empty() {
            self.poll_vms();
        }
        let (host, operation) = self.pending.as_ref()?;
        let result = match operation {
            Operation::Checking(_) => {
                let Some((_, Operation::Checking(check))) = self.pending.as_mut() else {
                    unreachable!()
                };
                check.poll()?
            }
            Operation::PreparingVm(provision) => {
                if let Some(line) = provision.progress.try_iter().last() {
                    self.message(&line);
                }
                let result = match provision.result.try_recv() {
                    Ok(result) => result,
                    Err(TryRecvError::Empty) => return None,
                    Err(TryRecvError::Disconnected) => {
                        Err("VM preparation stopped unexpectedly.".into())
                    }
                };
                let Host::LocalVm { port, .. } = host else {
                    unreachable!()
                };
                let specs = (self.rows.ivars().borrow().saved.iter())
                    .find(|machine| machine.matches(host))
                    .map(vm_specs)
                    .unwrap_or_default();
                match result.and_then(|(helper, workspace, name)| {
                    VmRun::start(&helper, &name, &workspace, *port, &specs)
                }) {
                    Ok(run) => {
                        self.vms.insert(*port, run);
                        let host = host.clone();
                        let desktop = vm_run::wait_for_desktop(host.clone());
                        self.pending = Some((host, Operation::WaitingForDesktop(desktop)));
                        self.message(
                            "Waiting for the Omarchy desktop. First boot can take a few minutes.",
                        );
                        self.update_controls();
                        return None;
                    }
                    Err(error) => Err(error),
                }
            }
            Operation::WaitingForDesktop(receiver) => {
                let result = match receiver.try_recv() {
                    Ok(result) => result,
                    Err(TryRecvError::Empty) => return None,
                    Err(TryRecvError::Disconnected) => {
                        Err("Could not check the Omarchy desktop.".into())
                    }
                };
                match result.and_then(|()| remote::install_agent(host)) {
                    Ok(task) => {
                        self.message("Installing the bridge agent…");
                        self.pending =
                            Some((host.clone(), Operation::Installing(Instant::now(), task)));
                        self.update_controls();
                        return None;
                    }
                    Err(error) => Err(error),
                }
            }
            Operation::Installing(started, task) => {
                let result = task.poll().or_else(|| {
                    (started.elapsed() >= Duration::from_secs(600))
                        .then(|| Err("Timed out installing the bridge agent.".into()))
                })?;
                match result.and_then(|()| CatalogueCheck::start(host)) {
                    Ok(check) => {
                        self.message("Bridge agent installed. Checking desktop apps…");
                        self.pending = Some((host.clone(), Operation::Checking(check)));
                        self.update_controls();
                        return None;
                    }
                    Err(error) => Err(error),
                }
            }
        };
        let (host, operation) = self.pending.take().expect("polled pending machine");
        match result.and_then(|apps| {
            host.save_to(&self.target_path)
                .map_err(|error| format!("Could not select this machine. {error}"))?;
            Ok(apps)
        }) {
            Ok(apps) => {
                if let Host::LocalVm { port, user, .. } = &host {
                    self.verified_access.insert(*port, user.clone());
                    self.repair_agent.remove(port);
                }
                self.update_controls();
                self.message(&format!(
                    "Connected to {}. Found {} desktop apps.",
                    host.name(),
                    apps.len()
                ));
                Some((host, apps))
            }
            Err(mut error) => {
                if let Host::LocalVm { port, .. } = &host {
                    self.verified_access.remove(port);
                    let missing_agent =
                        "Use Set up access in Manage Machines to install the bridge agent.";
                    if self.selected().is_some_and(|machine| {
                        matches!(
                            machine.connection,
                            MachineConnection::Vm {
                                unattended: true,
                                ..
                            }
                        )
                    }) && (matches!(&operation, Operation::Installing(..))
                        || error.contains(missing_agent)
                        || error.contains("Install the guest server using Set up access"))
                    {
                        self.repair_agent.insert(*port);
                        error = error.replace(missing_agent, "The VM is missing its bridge agent.");
                    }
                }
                self.update_controls();
                let help = match (&host, operation) {
                    (_, Operation::PreparingVm(_)) => " Click Start VM to retry.",
                    (_, Operation::WaitingForDesktop(_)) => {
                        " Wait for Omarchy to finish starting, then click Connect."
                    }
                    (Host::LocalVm { port, .. }, _) if self.repair_agent.contains(port) => {
                        " Click Retry agent setup to reinstall the bridge agent and connect."
                    }
                    (Host::LocalVm { .. }, _)
                        if self
                            .selected()
                            .as_ref()
                            .is_some_and(|machine| self.vm_setup_needed(machine)) =>
                    {
                        " Check that Omarchy is running. If SSH access is missing, choose Set up access."
                    }
                    (Host::LocalVm { .. }, _) => {
                        " Check that Omarchy is running and its SSH port is reachable, then click Connect to retry."
                    }
                    (Host::Ssh(_), _) => " Check SSH key login and host trust in Terminal.",
                };
                eprintln!("omsubsys: Connect to {} failed. {error}", host.name());
                self.error(&format!("{error}{help}"));
                None
            }
        }
    }
}
