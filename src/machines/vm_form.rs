//! The new VM form: name, guest account and sliders for its size.
use super::{Machines, NewMachine, text};
use crate::{
    config::Host,
    machine_store::{self, HostSpecs, HostSpecsExt, Machine, MachineConnection, VmSpecs},
};
use objc2::DefinedClass;
use objc2_foundation::{NSString, NSUserName};

impl Machines {
    pub fn begin_add(&mut self, kind: NewMachine) {
        if self.pending.is_some() || self.load_error.is_some() {
            return;
        }
        self.details = true;
        self.confirming_removal = false;
        self.editing = Some(kind);
        self.editing_vm_options = false;
        match kind {
            NewMachine::Remote => self.set_input("SSH alias or user@host", ""),
            NewMachine::Vm => {
                let data = self.rows.ivars().borrow();
                self.set_input("VM name", &default_vm_name(&data.saved));
                self.guest_user.setStringValue(&text(&mac_guest_username()));
                self.guest_password.setStringValue(&text(""));
                let host = HostSpecs::detect(&self.vm_data_directory.join("VMs"));
                for (slider, (min, auto, max)) in self.specs.iter().zip(host.ranges()) {
                    slider.setMinValue(min.into());
                    slider.setMaxValue(max.into());
                    slider.setDoubleValue(auto.into());
                    slider.setToolTip(Some(&text(&format!("Suggested for this Mac: {auto}"))));
                }
                self.show_spec_values();
            }
        }
        self.message("");
        self.update_controls();
        match kind {
            NewMachine::Vm => self.window.makeFirstResponder(Some(&self.save)),
            NewMachine::Remote => self.window.makeFirstResponder(Some(&self.input)),
        };
    }

    pub fn toggle_vm_options(&mut self) {
        if self.editing == Some(NewMachine::Vm) {
            self.input.validateEditing();
            self.guest_user.validateEditing();
            self.guest_password.validateEditing();
            self.editing_vm_options = !self.editing_vm_options;
            self.update_controls();
        }
    }

    pub fn cancel_add(&mut self) {
        self.details = false;
        self.message("");
        self.selection_changed();
    }

    fn spec_numbers(&self) -> [u32; 3] {
        self.specs
            .each_ref()
            .map(|slider| slider.doubleValue().round() as u32)
    }

    pub fn show_spec_values(&self) {
        let [cpus, memory, disk] = self.spec_numbers();
        self.vm_summary.setStringValue(&text(&format!(
            "{cpus} CPUs  /  {memory} GiB memory  /  {disk} GiB disk"
        )));
        let labels = [
            format!("{cpus} CPUs"),
            format!("{memory} GiB memory"),
            format!("{disk} GiB disk"),
        ];
        for (value, label) in self.spec_values.iter().zip(labels) {
            value.setStringValue(&text(&label));
        }
    }

    pub fn save_new(&mut self) {
        let Some(kind) = self.editing else {
            return;
        };
        #[cfg(test)]
        if kind == NewMachine::Vm && crate::config::playground() {
            self.error("VM provisioning is disabled in omsubsys Lab.");
            return;
        }
        self.input.validateEditing();
        let value = self.input.stringValue().to_string();
        let credentials = if kind == NewMachine::Vm {
            self.guest_user.validateEditing();
            self.guest_password.validateEditing();
            let user = self.guest_user.stringValue().to_string();
            let [cpus, memory_gib, disk_gib] = self.spec_numbers().map(Some);
            let specs = VmSpecs {
                cpus,
                memory_gib,
                disk_gib,
            };
            if !valid_guest_username(&user) {
                self.editing_vm_options = true;
                self.update_controls();
                self.window.makeFirstResponder(Some(&self.guest_user));
                self.error(
                    "Enter a Linux guest username starting with a lowercase letter or underscore.",
                );
                return;
            }
            let mut password = self.guest_password.stringValue().to_string().into_bytes();
            if password.len() > 256 || password.iter().any(|byte| b"\r\n\0".contains(byte)) {
                password.fill(0);
                self.editing_vm_options = true;
                self.update_controls();
                self.window.makeFirstResponder(Some(&self.guest_password));
                self.error("Enter a guest password on one line, up to 256 bytes.");
                return;
            }
            Some((user, password, specs))
        } else {
            None
        };
        let mut saved = self.rows.ivars().borrow().saved.clone();
        let machine = match kind {
            NewMachine::Vm => {
                let specs = credentials.as_ref().map_or_else(VmSpecs::default, |c| c.2);
                machine_store::create_vm(&value, specs, &saved, |port| self.vms.contains_key(&port))
            }
            NewMachine::Remote => match Host::parse(&value) {
                Ok(host @ Host::Ssh(_)) => {
                    if let Some(row) = saved.iter().position(|machine| machine.matches(&host)) {
                        self.select(row);
                        self.message(
                            "This SSH machine is already saved. Connect to load its apps.",
                        );
                        self.window.makeFirstResponder(Some(&self.connect));
                        return;
                    }
                    Ok(Machine::from_host(&host))
                }
                _ => Err("Enter an SSH alias or user@host.".into()),
            },
        };
        match machine.and_then(|mut machine| {
            if let Some((username, ..)) = &credentials
                && let MachineConnection::Vm { user, .. } = &mut machine.connection
            {
                user.clone_from(username);
            }
            saved.push(machine.clone());
            self.store(saved)?;
            Ok(machine)
        }) {
            Ok(machine) => {
                self.table.reloadData();
                self.select((self.table.numberOfRows() - 1) as usize);
                if let Some((_, password, _)) = credentials {
                    self.prepare_new_vm(machine, password);
                } else {
                    self.message("SSH machine saved. Connect to load its apps.");
                    self.window.makeFirstResponder(Some(&self.connect));
                }
            }
            Err(error) => {
                if let Some((_, mut password, _)) = credentials {
                    password.fill(0);
                }
                self.error(&error);
            }
        }
    }
}

fn default_vm_name(saved: &[Machine]) -> String {
    if saved.iter().all(|machine| machine.name != "Omarchy") {
        return "Omarchy".into();
    }
    (2..)
        .map(|number| format!("Omarchy {number}"))
        .find(|name| saved.iter().all(|machine| &machine.name != name))
        .expect("a finite list cannot use every VM name")
}

pub(super) fn mac_guest_username() -> String {
    let username = NSUserName().to_string();
    if valid_guest_username(&username) {
        username
    } else {
        "omarchy".into()
    }
}

fn valid_guest_username(username: &str) -> bool {
    username.len() <= 31
        && username != "root"
        && username.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        && username
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_-".contains(&c))
}

pub(super) fn mac_keyboard_layout() -> Option<String> {
    use std::ffi::c_void;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut c_void;
        fn TISGetInputSourceProperty(source: *mut c_void, key: *const c_void) -> *const NSString;
        static kTISPropertyInputSourceID: *const c_void;
        static kTISPropertyLocalizedName: *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *mut c_void);
    }

    // TIS owns these CFString properties until the copied input source is released.
    unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() {
            return None;
        }
        let id = TISGetInputSourceProperty(source, kTISPropertyInputSourceID)
            .as_ref()
            .map(ToString::to_string);
        let layout = match id.as_deref() {
            Some("com.apple.keylayout.ABC" | "com.apple.keylayout.US") => {
                Some("English (US)".into())
            }
            Some("com.apple.keylayout.British") => Some("English (UK)".into()),
            _ => TISGetInputSourceProperty(source, kTISPropertyLocalizedName)
                .as_ref()
                .map(ToString::to_string),
        };
        CFRelease(source);
        layout
    }
}
