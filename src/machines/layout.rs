use super::{
    Machines, NewMachine,
    connect::Operation,
    mac_guest_username, text,
    vm::{VmState, vm_supported},
    vm_form::mac_keyboard_layout,
};
use crate::{
    launcher::{GREEN, MUTED, color, rect},
    machine_store::MachineConnection,
    remote,
};
use objc2_app_kit::*;

fn set_return_key(button: &NSButton, active: bool) {
    button.setKeyEquivalent(&text(if active { "\r" } else { "" }));
}

impl Machines {
    fn layout_screen(&self, detail: bool, creating_vm: bool, vm: bool, busy: bool) {
        let editing = self.editing.is_some();
        let advanced = creating_vm && self.editing_vm_options;
        let empty = !detail && self.table.numberOfRows() == 0;
        let list_height = (self.table.numberOfRows() as f64 * 64.).clamp(80., 232.);
        let height = if empty {
            356.
        } else if !detail {
            256. + list_height
        } else if busy {
            330.
        } else if advanced {
            540.
        } else if creating_vm {
            364.
        } else if editing {
            330.
        } else {
            400.
        };
        if self.window.contentView().unwrap().frame().size.height != height {
            self.window
                .setContentSize(objc2_foundation::NSSize::new(520., height));
        }
        self.close.setFrame(rect(464., height - 47., 28., 28.));
        self.title.setFrame(rect(28., height - 86., 456., 36.));
        self.title
            .setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        self.back_button
            .setTitle(&text(if self.table.numberOfRows() == 0 {
                "‹ Setup"
            } else {
                "‹ Machines"
            }));
        self.back_button.setFrame(rect(20., height - 46., 92., 28.));
        self.subtitle.setFrame(rect(28., height - 126., 464., 34.));
        let subtitle = match self.editing {
            Some(NewMachine::Remote) => "Connect over SSH to open apps from an Omarchy machine you already use.".into(),
            Some(NewMachine::Vm) => "Start Docker Desktop before creating your VM. omsubsys will set up Omarchy and open your apps when it’s ready.".into(),
            None if detail => self.selected()
                .map(|m| format!("{}  /  {}", m.kind(), m.address()))
                .unwrap_or_default(),
            None if empty => "Choose where your Linux apps will run.".into(),
            None => "Select a machine to open its apps or manage its settings.".into(),
        };
        self.subtitle.setStringValue(&text(&subtitle));
        let supports_vm = vm_supported();
        for (index, (labels, heading, description)) in [
            (
                &self.local_option,
                "On this Mac",
                if supports_vm {
                    "Create an Omarchy VM with settings sized for your Mac."
                } else {
                    "Requires Apple silicon and macOS 15 or newer."
                },
            ),
            (
                &self.ssh_option,
                "Over SSH",
                "Use an Omarchy machine you already have access to.",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 149. - index as f64 * 84.;
            self.option_backgrounds[index].setHidden(!empty);
            self.option_backgrounds[index].setFrame(rect(28., y, 464., 74.));
            for (label, value, frame) in [
                (&labels[0], heading, rect(44., y + 46., 254., 20.)),
                (&labels[1], description, rect(44., y + 8., 254., 34.)),
            ] {
                label.setHidden(!empty);
                label.setFrame(frame);
                label.setStringValue(&text(value));
            }
        }
        self.scroll.setFrame(rect(28., 84., 464., list_height));
        self.scroll.setHidden(detail || empty);
        self.add_remote
            .setTitle(&text(if empty { "Use SSH…" } else { "+ Add remote" }));
        self.add_remote.setBordered(empty);
        self.add_remote.setFrame(if empty {
            rect(318., 85., 158., 34.)
        } else {
            rect(24., height - 164., 216., 32.)
        });
        self.create_vm.setTitle(&text(if empty {
            "Set up Omarchy"
        } else {
            "+ Create VM"
        }));
        self.create_vm.setFrame(if empty {
            rect(318., 169., 158., 34.)
        } else {
            rect(260., height - 164., 232., 32.)
        });
        self.create_vm.setBordered(empty);
        self.create_vm
            .setContentTintColor((!empty).then(|| color(GREEN)).as_deref());
        self.footer_rule.setFrame(rect(28., 69., 464., 1.));
        let feedback_frame = if busy && detail {
            rect(28., 80., 464., 62.)
        } else if self.confirming_removal {
            rect(28., 178., 464., 72.)
        } else if empty {
            rect(28., 20., 464., 42.)
        } else if editing {
            rect(28., 74., 464., 40.)
        } else if detail {
            rect(28., 78., 464., 62.)
        } else {
            rect(28., 59., 464., 22.)
        };
        self.feedback.setFrame(feedback_frame);
        self.footer_rule.setHidden(!detail);
        self.operation_title.setHidden(!busy || !detail);
        self.operation_title.setFrame(rect(28., 175., 464., 24.));
        self.progress.setFrame(if detail {
            rect(28., 151., 464., 14.)
        } else {
            rect(28., 76., 464., 8.)
        });
        self.vm_status.setFrame(if busy {
            rect(28., 28., 464., 36.)
        } else {
            rect(28., 222., 464., 45.)
        });
        self.layout_fields(vm);
        self.layout_actions(detail);
    }

    fn layout_fields(&self, vm: bool) {
        let editing = self.editing.is_some();
        let creating_vm = self.editing == Some(NewMachine::Vm);
        let advanced = creating_vm && self.editing_vm_options;
        let input_y = if advanced {
            322.
        } else if editing {
            148.
        } else {
            173.
        };
        self.input.setFrame(rect(
            28.,
            input_y,
            if self.setup_vm.isHidden() { 464. } else { 300. },
            28.,
        ));
        self.guest_user.setFrame(rect(28., 255., 220., 28.));
        self.guest_password.setFrame(rect(272., 255., 220., 28.));
        for (index, (slider, value)) in self.specs.iter().zip(&self.spec_values).enumerate() {
            let x = 28. + index as f64 * 160.;
            slider.setFrame(rect(x, 203., 144., 24.));
            value.setFrame(rect(x, 180., 144., 18.));
        }
        let input_title = match self.editing {
            Some(NewMachine::Vm) => "VM name",
            Some(NewMachine::Remote) => "SSH destination",
            None => "Guest username",
        };
        let labels = [
            (
                input_title,
                self.input.isHidden(),
                rect(28., input_y + 32., 464., 18.),
            ),
            (
                "Guest username",
                self.guest_user.isHidden(),
                rect(28., 287., 220., 18.),
            ),
            (
                "Guest password (optional)",
                self.guest_password.isHidden(),
                rect(272., 287., 220., 18.),
            ),
        ];
        for (label, (title, hidden, frame)) in self.field_labels.iter().zip(labels) {
            label.setHidden(hidden);
            label.setFrame(frame);
            label.setStringValue(&text(title));
        }
        self.vm_identity.setHidden(!creating_vm || advanced);
        self.vm_identity.setFrame(rect(28., 211., 464., 24.));
        if creating_vm && !advanced {
            self.vm_identity.setStringValue(&text(&format!(
                "{}  /  Guest: {}",
                self.input.stringValue(),
                self.guest_user.stringValue(),
            )));
        }
        self.vm_summary.setHidden(!creating_vm || advanced);
        self.vm_summary.setFrame(rect(28., 185., 464., 24.));
        self.vm_options.setHidden(!creating_vm);
        self.vm_options.setTitle(&text(if advanced {
            "Hide settings"
        } else {
            "Customize settings…"
        }));
        self.vm_options.setFrame(rect(20., 20., 164., 34.));
        self.hint.setFrame(if advanced {
            rect(28., 132., 464., 37.)
        } else if creating_vm {
            rect(28., 134., 464., 39.)
        } else if editing {
            rect(28., 116., 464., 29.)
        } else if vm {
            rect(28., 140., 464., 33.)
        } else {
            rect(28., 232., 464., 48.)
        });
    }

    fn layout_actions(&self, detail: bool) {
        let primary = rect(306., 20., 186., 34.);
        let connection = if detail {
            primary
        } else {
            rect(260., 20., 232., 36.)
        };
        self.open_vm.setFrame(connection);
        self.setup_vm.setFrame(rect(340., 169., 152., 34.));
        self.install.setFrame(rect(138., 20., 154., 34.));
        self.cancel.setFrame(primary);
        self.details_button.setFrame(rect(28., 20., 216., 36.));
        self.remove.setTitle(&text(if self.confirming_removal {
            "Confirm remove"
        } else {
            "Remove…"
        }));
        self.remove.setFrame(rect(28., 20., 104., 34.));
        let removal_color = if self.confirming_removal {
            NSColor::systemRedColor()
        } else {
            color(MUTED)
        };
        self.remove.setContentTintColor(Some(&removal_color));
        self.connect.setFrame(connection);
        self.save.setFrame(primary);
    }

    pub(super) fn update_controls(&self) {
        let idle = self.pending.is_none();
        let selected = self.selected();
        let editing = self.editing.is_some();
        let show_details = self.details || editing;
        let onboarding = !show_details && self.table.numberOfRows() == 0;
        let heading = match self.editing {
            Some(NewMachine::Vm) => "Create an Omarchy VM",
            Some(NewMachine::Remote) => "Add a remote machine",
            None if show_details => selected
                .as_ref()
                .map_or("Machine settings", |m| m.name.as_str()),
            None if onboarding => "Set up omsubsys",
            None => "Your machines",
        };
        self.title.setStringValue(&text(heading));
        self.title.setHidden(false);
        self.back_button.setHidden(!show_details);
        self.back_button.setEnabled(idle);
        self.back_button
            .setKeyEquivalent(&text(if show_details { "\u{1b}" } else { "" }));
        self.add_remote.setHidden(show_details);
        self.create_vm.setHidden(show_details);
        let creating_vm = self.editing == Some(NewMachine::Vm);
        let vm_state = selected
            .as_ref()
            .filter(|_| !editing)
            .and_then(|machine| self.vm_state(machine));
        let vm = vm_state.is_some();
        let remote = selected.is_some() && !vm;
        let usable = idle && !self.confirming_removal;
        let busy = !self.confirming_removal && (!idle || vm_state == Some(VmState::Starting));
        let advanced = creating_vm && self.editing_vm_options;
        self.remove
            .setHidden(!show_details || editing || selected.is_none() || busy);
        let vm_setup_needed = selected
            .as_ref()
            .is_some_and(|machine| self.vm_setup_needed(machine));
        let start_primary = matches!(vm_state, Some(VmState::Stopped | VmState::Starting));
        self.details_button
            .setHidden(show_details || selected.is_none());
        self.details_button.setEnabled(idle);
        let can_add = idle && self.load_error.is_none();
        let supports_vm = vm_supported();
        self.add_remote.setEnabled(can_add);
        self.create_vm.setEnabled(can_add && supports_vm);
        set_return_key(&self.create_vm, onboarding && can_add && supports_vm);
        set_return_key(&self.add_remote, onboarding && can_add && !supports_vm);
        self.input.setHidden(
            !show_details
                || busy
                || (!editing && !vm)
                || self.confirming_removal
                || (creating_vm && !advanced),
        );
        self.input.setEnabled(usable);
        self.guest_user.setHidden(!advanced);
        self.guest_password.setHidden(!advanced);
        for slider in &self.specs {
            slider.setHidden(!advanced);
            slider.setEnabled(idle);
        }
        for value in &self.spec_values {
            value.setHidden(!advanced);
        }
        self.table.setEnabled(idle && !editing);
        self.save.setHidden(!editing);
        set_return_key(&self.save, editing && idle);
        self.cancel.setHidden(!self.confirming_removal);
        set_return_key(&self.cancel, self.confirming_removal);
        self.save.setEnabled(idle);
        self.guest_user.setEnabled(idle);
        self.guest_password.setEnabled(idle);
        self.open_vm
            .setHidden(!start_primary || self.confirming_removal);
        let can_start = usable && vm_state == Some(VmState::Stopped) && supports_vm;
        self.open_vm.setEnabled(can_start);
        self.open_vm
            .setTitle(&text(if vm_state == Some(VmState::Starting) {
                "Starting VM…"
            } else {
                "Start VM"
            }));
        set_return_key(&self.open_vm, can_start);
        let show_setup = show_details && !editing && !busy && !self.confirming_removal;
        self.setup_vm
            .setHidden(!show_setup || !vm_setup_needed || start_primary);
        self.setup_vm.setEnabled(usable && supports_vm);
        self.install
            .setHidden(!show_setup || !remote || !remote::can_install_agent());
        self.install.setEnabled(usable);
        let show_connect = !editing
            && selected.is_some()
            && !start_primary
            && !self.confirming_removal
            && (!show_details || !busy);
        let retry_agent = self
            .selected_vm_port()
            .is_some_and(|port| self.repair_agent.contains(&port));
        self.connect.setTitle(&text(if retry_agent {
            "Retry agent setup"
        } else {
            "Connect"
        }));
        self.connect.setHidden(!show_connect);
        self.connect.setEnabled(show_connect && usable);
        set_return_key(&self.connect, show_connect && usable);
        self.remove
            .setEnabled(idle && !editing && selected.is_some() && self.load_error.is_none());

        self.vm_status
            .setHidden(!show_details || editing || !vm || self.confirming_removal);
        if let Some(state) = vm_state {
            let state = match state {
                VmState::External => "Managed externally",
                VmState::Stopped => "Stopped",
                VmState::Starting => "Starting",
                VmState::Running => "Running",
            };
            let access = match selected.as_ref().map(|machine| &machine.connection) {
                Some(MachineConnection::Vm { port, user, .. })
                    if self.verified_access.get(port) == Some(user) =>
                {
                    "Verified this session"
                }
                Some(MachineConnection::Vm {
                    unattended: true, ..
                }) => "Automatic setup",
                _ => "Unverified",
            };
            self.vm_status
                .setStringValue(&text(&format!("VM status: {state}\nAccess: {access}")));
        }
        if busy == self.progress.isHidden() {
            self.progress.setHidden(!busy);
            if busy {
                // SAFETY: These AppKit actions accept a nil sender.
                unsafe { self.progress.startAnimation(None) };
            } else {
                unsafe { self.progress.stopAnimation(None) };
            }
        }
        let phase = match self.pending.as_ref().map(|(_, operation)| operation) {
            Some(Operation::PreparingVm(_)) => "Preparing your VM",
            Some(Operation::WaitingForDesktop(_)) => "Starting Omarchy",
            Some(Operation::Installing(..)) => "Setting up app access",
            Some(Operation::Checking(_)) => "Loading desktop apps",
            None => "Starting your VM",
        };
        self.operation_title.setStringValue(&text(phase));

        let hint = match self.editing {
            Some(NewMachine::Remote) => {
                "Use an SSH alias (such as studio) or user@host. First confirm key-based login in Terminal."
            }
            Some(NewMachine::Vm) if advanced => {
                "Leave the password blank to generate one for sign-in and sudo."
            }
            Some(NewMachine::Vm) => {
                "omsubsys will generate a guest password. You can set your own in Customize settings."
            }
            None if start_primary && !supports_vm => {
                "Starting a local VM requires Apple silicon and macOS 15 or newer."
            }
            None if vm_state == Some(VmState::External) && vm_setup_needed => {
                "Start the VM in its own app. If SSH access is missing, sign in to Omarchy and choose Set up access."
            }
            None if vm_state == Some(VmState::External) => {
                "Start the VM in its own app before connecting."
            }
            None if vm_state == Some(VmState::Stopped) => "Start this VM before connecting.",
            None if vm_state == Some(VmState::Starting) => "",
            None if vm_setup_needed => {
                "If SSH access is missing, sign in to Omarchy and choose Set up access."
            }
            None if vm => "",
            None if remote && remote::can_install_agent() => {
                "If this machine needs the omsubsys bridge, choose Install agent."
            }
            None if remote => {
                "The omsubsys bridge agent must already be installed on this machine."
            }
            None => "Add an SSH machine or create an Omarchy VM.",
        };
        let mut hint = hint.to_owned();
        if !editing
            && !busy
            && matches!(selected.as_ref().map(|machine| &machine.connection),
                Some(MachineConnection::Vm { user, .. }) if supports_vm && user.is_empty())
        {
            let username = mac_guest_username();
            if !username.is_empty() {
                hint.push_str(&format!(" Suggested guest username: {username}."));
            }
            if let Some(layout) = mac_keyboard_layout() {
                hint.push_str(&format!(" Mac layout: {layout}."));
            }
        }
        self.hint
            .setHidden(!show_details || busy || self.confirming_removal);
        self.layout_screen(show_details, creating_vm, vm, busy);
        self.hint.setStringValue(&text(&hint));
        self.hint.setToolTip(Some(&text(&hint)));
        self.save.setTitle(&text(if creating_vm {
            "Create and start VM"
        } else {
            "Save Machine"
        }));
        self.window.recalculateKeyViewLoop();
    }
}
