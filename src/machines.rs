//! AppKit machine list and onboarding actions.
#[path = "machines/build.rs"]
mod build;
#[path = "machines/connect.rs"]
mod connect;
#[path = "machines/layout.rs"]
mod layout;
#[path = "machines/rows.rs"]
mod rows;
#[path = "machines/vm.rs"]
mod vm;
#[path = "machines/vm_form.rs"]
mod vm_form;
use crate::{
    config::{self, Host},
    machine_store::{self, Machine, MachineConnection},
    vm_run::VmRun,
};
pub use connect::CatalogueCheck;
use connect::Operation;
use objc2::{DefinedClass, MainThreadOnly, rc::Retained};
use objc2_app_kit::*;
use objc2_foundation::{NSIndexSet, NSString};
use rows::MachineRows;
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::PathBuf,
};
use vm::RuntimePreparation;
use vm_form::mac_guest_username;

fn text(value: &str) -> Retained<NSString> {
    NSString::from_str(value)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NewMachine {
    Remote,
    Vm,
}

pub struct Machines {
    window: Retained<NSWindow>,
    rows: Retained<MachineRows>,
    table: Retained<NSTableView>,
    scroll: Retained<NSScrollView>,
    subtitle: Retained<NSTextField>,
    local_option: [Retained<NSTextField>; 2],
    ssh_option: [Retained<NSTextField>; 2],
    option_backgrounds: [Retained<NSBox>; 2],
    vm_identity: Retained<NSTextField>,
    vm_summary: Retained<NSTextField>,
    vm_options: Retained<NSButton>,
    editing_vm_options: bool,
    operation_title: Retained<NSTextField>,
    footer_rule: Retained<NSBox>,
    field_labels: [Retained<NSTextField>; 3],
    input: Retained<NSTextField>,
    guest_user: Retained<NSTextField>,
    guest_password: Retained<NSSecureTextField>,
    // CPUs, memory GiB and disk GiB for a new VM, with the value under each slider.
    specs: [Retained<NSSlider>; 3],
    spec_values: [Retained<NSTextField>; 3],
    hint: Retained<NSTextField>,
    feedback: Retained<NSTextField>,
    vm_status: Retained<NSTextField>,
    progress: Retained<NSProgressIndicator>,
    add_remote: Retained<NSButton>,
    create_vm: Retained<NSButton>,
    save: Retained<NSButton>,
    cancel: Retained<NSButton>,
    open_vm: Retained<NSButton>,
    setup_vm: Retained<NSButton>,
    install: Retained<NSButton>,
    connect: Retained<NSButton>,
    remove: Retained<NSButton>,
    back_button: Retained<NSButton>,
    details_button: Retained<NSButton>,
    title: Retained<NSTextField>,
    close: Retained<NSButton>,
    details: bool,
    confirming_removal: bool,
    path: PathBuf,
    target_path: PathBuf,
    load_error: Option<String>,
    editing: Option<NewMachine>,
    selection: isize,
    pending: Option<(Host, Operation)>,
    vms: HashMap<u16, VmRun>,
    verified_access: HashMap<u16, String>,
    repair_agent: HashSet<u16>,
    runtime: Option<RuntimePreparation>,
    vm_data_directory: PathBuf,
}

impl Machines {
    pub fn present(&mut self) {
        if self.table.selectedRow() < 0 && self.editing.is_none() && self.table.numberOfRows() > 0 {
            let active = self.rows.ivars().borrow();
            let row = active
                .active
                .as_ref()
                .and_then(|host| {
                    active
                        .saved
                        .iter()
                        .position(|machine| machine.matches(host))
                })
                .unwrap_or(0);
            drop(active);
            self.select(row);
        }
        self.window.makeKeyAndOrderFront(None);
        if self.table.numberOfRows() == 0 && self.editing.is_none() {
            let primary = if self.create_vm.isEnabled() {
                &self.create_vm
            } else {
                &self.add_remote
            };
            if primary.isEnabled() {
                self.window.makeFirstResponder(Some(primary));
            }
        }
        #[allow(deprecated)]
        NSApplication::sharedApplication(self.window.mtm()).activateIgnoringOtherApps(true);
    }

    pub fn dismiss(&self) {
        self.window.orderOut(None);
    }

    pub fn set_current(&mut self, host: Option<&Host>) {
        let connected = self
            .selected()
            .is_some_and(|machine| host.is_some_and(|host| machine.matches(host)));
        let feedback = self.feedback.stringValue();
        if let Some(host) = host
            && self.load_error.is_none()
        {
            let mut saved = self.rows.ivars().borrow().saved.clone();
            if !saved.iter().any(|machine| machine.matches(host)) {
                saved.push(Machine::from_host(host));
                if let Err(error) = machine_store::save(&self.path, &saved) {
                    self.message(&error);
                }
                self.rows.ivars().borrow_mut().saved = saved;
            }
        }
        self.rows.ivars().borrow_mut().active = host.cloned();
        self.reload_rows();
        if connected && feedback.to_string().starts_with("Connected to ") {
            self.feedback.setStringValue(&feedback);
            self.feedback.setToolTip(Some(&feedback));
        }
    }

    pub fn load_current(&self) -> Result<Host, String> {
        Host::load_from(&self.target_path)
    }

    pub fn display_name(&self, host: &Host) -> Option<String> {
        self.rows
            .ivars()
            .borrow()
            .saved
            .iter()
            .find(|machine| machine.matches(host))
            .map(|machine| machine.name.clone())
    }

    pub fn guest_password_file(&self, host: &Host) -> Option<PathBuf> {
        self.rows
            .ivars()
            .borrow()
            .saved
            .iter()
            .find(|machine| machine.matches(host))?
            .guest_password_file(
                crate::config::platform(),
                &self.vm_data_directory.join("VMs"),
            )
    }

    fn selected(&self) -> Option<Machine> {
        self.rows
            .ivars()
            .borrow()
            .saved
            .get(self.table.selectedRow() as usize)
            .cloned()
    }

    fn select(&mut self, row: usize) {
        self.table
            .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
        self.table.scrollRowToVisible(row as isize);
        self.selection_changed();
    }

    fn reload_rows(&mut self) {
        let last = self.table.selectedRow();
        self.table.reloadData();
        if last >= 0 && last < self.table.numberOfRows() {
            self.select(last as usize);
        }
    }

    fn selection_changed(&mut self) {
        self.confirming_removal = false;
        self.message(self.load_error.as_deref().unwrap_or(""));
        self.selection = self.table.selectedRow();
        self.editing = None;
        self.guest_password.setStringValue(&text(""));
        if let Some(Machine {
            connection: MachineConnection::Vm { user, port, .. },
            ..
        }) = self.selected()
        {
            let suggestion = if user.is_empty() {
                mac_guest_username()
            } else {
                user
            };
            self.set_input("Guest username", &suggestion);
            if let Some(run) = self.vms.get(&port) {
                self.message(run.message());
            } else if let Some(runtime) = &self.runtime
                && runtime.queued.contains_key(&port)
            {
                self.message("Preparing the Omarchy runtime…");
            }
        }
        self.update_controls();
    }

    fn set_input(&self, label: &str, value: &str) {
        self.input.setPlaceholderString(Some(&text(label)));
        self.input.setAccessibilityLabel(Some(&text(label)));
        self.input.setStringValue(&text(value));
    }

    fn message(&self, value: &str) {
        if self.confirming_removal {
            return;
        }
        self.feedback
            .setTextColor(Some(&crate::launcher::color(crate::launcher::MUTED)));
        self.feedback.setStringValue(&text(value));
        self.feedback.setToolTip(Some(&text(value)));
    }

    fn error(&self, value: &str) {
        self.message(value);
        self.feedback
            .setTextColor(Some(&crate::launcher::color(0xf1b39f)));
    }

    fn store(&self, saved: Vec<Machine>) -> Result<(), String> {
        if let Some(error) = &self.load_error {
            return Err(error.clone());
        }
        machine_store::save(&self.path, &saved)?;
        self.rows.ivars().borrow_mut().saved = saved;
        Ok(())
    }

    pub fn request_remove(&mut self) -> bool {
        if self.pending.is_some()
            || self.editing.is_some()
            || !self.details
            || self.load_error.is_some()
        {
            return false;
        }
        let Some(machine) = self.selected() else {
            return false;
        };
        if self.confirming_removal {
            self.confirming_removal = false;
            let removed_current = self.remove_selected();
            self.update_controls();
            return removed_current;
        }
        self.message(match machine.connection {
            MachineConnection::Vm {
                workspace: Some(_), ..
            } => "Removing this VM will permanently delete its disk and all data on it.",
            _ => "Remove this machine from omsubsys’s saved machines?",
        });
        self.confirming_removal = true;
        self.update_controls();
        self.window.makeFirstResponder(Some(&self.cancel));
        false
    }

    pub fn cancel_remove(&mut self) {
        if self.confirming_removal {
            self.confirming_removal = false;
            self.message("");
            self.update_controls();
            self.window.makeFirstResponder(Some(&self.remove));
        }
    }

    pub fn remove_selected(&mut self) -> bool {
        let row = self.table.selectedRow() as usize;
        let mut saved = self.rows.ivars().borrow().saved.clone();
        if self.editing.is_some()
            || self.pending.is_some()
            || self.load_error.is_some()
            || row >= saved.len()
        {
            return false;
        }
        let removed = saved.remove(row);
        let was_current = self
            .rows
            .ivars()
            .borrow()
            .active
            .as_ref()
            .is_some_and(|host| removed.matches(host));
        if let MachineConnection::Vm { port, .. } = &removed.connection {
            self.verified_access.remove(port);
            self.repair_agent.remove(port);
            if let Some(runtime) = &mut self.runtime {
                runtime.queued.remove(port);
            }
            if let Some(run) = self.vms.remove(port)
                && let Err(error) = run.shutdown()
            {
                self.message(&error);
                return false;
            }
            if let Err(error) = removed.remove_vm_storage(&self.vm_data_directory.join("VMs")) {
                self.message(&error);
                return false;
            }
        }
        let previous_target = match self.clear_target(&removed) {
            Ok(previous) => previous,
            Err(error) => {
                self.message(&format!("Could not clear the selected machine. {error}"));
                return false;
            }
        };
        if let Err(error) = self.store(saved) {
            if let Some(previous) = previous_target
                && let Err(restore) = config::write_atomic(&self.target_path, &previous)
            {
                self.message(&format!(
                    "{error} Could not restore the selected machine. {restore}"
                ));
            } else {
                self.message(&error);
            }
            return false;
        }

        self.details = false;
        self.table.reloadData();
        let count = self.table.numberOfRows() as usize;
        if count > 0 {
            self.select(row.min(count - 1));
        } else {
            self.details = false;
            self.selection_changed();
        }
        self.message(&format!("Removed {}.", removed.name));
        self.window.makeFirstResponder(Some(&self.table));
        was_current
    }

    fn clear_target(&self, removed: &Machine) -> io::Result<Option<Vec<u8>>> {
        let previous = match fs::read(&self.target_path) {
            Ok(previous) => previous,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if let Ok(value) = std::str::from_utf8(&previous)
            && Host::parse(value).is_ok_and(|host| removed.matches(&host))
        {
            // Keep the file so checkout-local configuration stays in use.
            config::write_atomic(&self.target_path, b"")?;
            return Ok(Some(previous));
        }
        Ok(None)
    }

    pub fn show_details(&mut self) {
        if self.pending.is_none() && self.editing.is_none() && self.table.clickedRow() >= 0 {
            self.select(self.table.clickedRow() as usize);
        }
        self.show_selected_details();
    }

    pub fn show_selected_details(&mut self) {
        if self.selected().is_some() && self.pending.is_none() && self.editing.is_none() {
            self.selection_changed();
            self.details = true;
            self.update_controls();
            let primary = if self.open_vm.isHidden() {
                &self.connect
            } else {
                &self.open_vm
            };
            if primary.isEnabled() {
                self.window.makeFirstResponder(Some(primary));
            } else {
                self.window.makeFirstResponder(Some(&self.back_button));
            }
        }
    }

    pub fn show_list(&mut self) {
        if self.pending.is_some() {
            return;
        }
        if self.confirming_removal {
            self.cancel_remove();
            return;
        }
        self.cancel_add();
        if self.table.numberOfRows() == 0 {
            self.window
                .makeFirstResponder(Some(if self.create_vm.isEnabled() {
                    &self.create_vm
                } else {
                    &self.add_remote
                }));
        } else {
            self.window.makeFirstResponder(Some(&self.table));
        }
    }
}
