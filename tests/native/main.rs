//! Opt-in AppKit/SSH integration test. The fixture script supplies isolated SSH trust.
#![allow(dead_code, unused_imports)]
#[cfg(unix)]
#[path = "../../src/config.rs"]
mod config;
#[cfg(target_os = "macos")]
#[path = "../../src/dock_apps.rs"]
mod dock_apps;
#[cfg(target_os = "macos")]
#[path = "../../src/instance.rs"]
mod instance;
#[cfg(target_os = "macos")]
#[path = "../../src/launcher.rs"]
mod launcher;
#[cfg(target_os = "macos")]
#[path = "../../src/machine_store.rs"]
mod machine_store;
#[cfg(target_os = "macos")]
#[path = "../../src/machines.rs"]
mod machines;
#[cfg(unix)]
#[path = "../../src/remote.rs"]
mod remote;
#[cfg(target_os = "macos")]
#[path = "../../src/unlock.rs"]
mod unlock;
#[cfg(target_os = "macos")]
#[path = "../../src/viewer.rs"]
mod viewer;
#[cfg(target_os = "macos")]
#[path = "../../src/viewer_app.rs"]
mod viewer_app;
#[cfg(target_os = "macos")]
#[path = "../../src/vm_run.rs"]
mod vm_run;

#[cfg(target_os = "macos")]
mod ui {
    include!("../../src/ui.rs");
    use objc2_foundation::{NSDate, NSPoint, NSRunLoop};
    use std::time::{Duration, Instant};

    thread_local! {
        static SESSIONS: RefCell<Vec<crate::viewer_app::Session>> = const { RefCell::new(Vec::new()) };
    }

    // Inspect AppKit pixels and send native events in-process. The fixture also
    // exercises Launch Services and the separate viewer process in dock_smoke.
    fn open_in_process(host: &Host, app: &remote::App) -> Result<(), String> {
        SESSIONS.with_borrow_mut(|sessions| {
            if let Some(session) = sessions
                .iter()
                .find(|session| session.host.name() == host.name() && session.app.id == app.id)
            {
                session.reopen();
            } else {
                NSApplication::sharedApplication(MainThreadMarker::new().unwrap())
                    .setActivationPolicy(NSApplicationActivationPolicy::Regular);
                sessions.push(crate::viewer_app::Session::start(
                    host.clone(),
                    app.clone(),
                    remote::guest_server::enabled(),
                )?);
            }
            Ok(())
        })
    }

    fn pump_until(delegate: &Delegate, ready: impl FnMut() -> bool) {
        pump_until_timeout(delegate, Duration::from_secs(30), ready);
    }

    fn pump_until_timeout(delegate: &Delegate, timeout: Duration, mut ready: impl FnMut() -> bool) {
        let start = Instant::now();
        loop {
            delegate.tick(sel!(tick:), None);
            SESSIONS.with_borrow_mut(|sessions| {
                let mut errors = Vec::new();
                sessions.retain_mut(|session| session.tick(delegate.mtm(), &mut errors));
                assert!(errors.is_empty(), "{errors:?}");
            });
            if ready() {
                return;
            }
            if start.elapsed() > timeout {
                panic!("timed out waiting for fixture state");
            }
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
        }
    }
    fn window(mtm: MainThreadMarker, title: &str) -> Option<Retained<NSWindow>> {
        NSApplication::sharedApplication(mtm)
            .windows()
            .iter()
            .find(|w| w.isVisible() && w.title().to_string() == title)
    }
    pub fn manage_machines() {
        let mtm = MainThreadMarker::new().unwrap();
        let app = NSApplication::sharedApplication(mtm);
        let root =
            std::env::temp_dir().join(format!("launchpad-appkit-{}", remote::token().unwrap()));
        let target_path = root.join("launchpad.local");
        let machine_path = target_path.with_extension("machines.json");
        let mut vm =
            crate::machine_store::create_vm("Saved VM", Default::default(), &[], |_| false)
                .unwrap();
        let ssh = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        if let crate::machine_store::MachineConnection::Vm { port, user, .. } = &mut vm.connection {
            *port = ssh.local_addr().unwrap().port();
            *user = "omarchy".into();
        }
        let vm_dir = vm
            .vm_storage(crate::config::platform(), &root.join("VMs"))
            .unwrap()
            .unwrap();
        std::fs::create_dir(vm_dir.join("shell")).unwrap();
        let vm_disk = vm_dir.join("shell/disk.img");
        std::fs::write(&vm_disk, b"guest data").unwrap();
        crate::machine_store::save(&machine_path, &[vm]).unwrap();
        let delegate = setup(
            mtm,
            Err("No machine selected.".into()),
            open_in_process,
            target_path.clone(),
        );
        delegate.with(|controller| controller.machines.use_vm_data_directory(root.clone()));
        app.finishLaunching();
        let menu = delegate
            .ivars()
            .borrow()
            .as_ref()
            .unwrap()
            ._status_item
            .menu(mtm)
            .unwrap();
        let item = menu.itemWithTitle(&text("Manage Machines")).unwrap();
        assert!(item.isEnabled());
        menu.performActionForItemAtIndex(menu.indexOfItem(&item));
        let panel =
            window(mtm, "Manage Machines").expect("Manage Machines opens from the status menu");
        let subviews = panel.contentView().unwrap().subviews();
        let scroll = subviews
            .iter()
            .find_map(|view| view.downcast::<NSScrollView>().ok())
            .expect("saved-machine table has a scroll view");
        let table = scroll
            .documentView()
            .unwrap()
            .downcast::<NSTableView>()
            .unwrap();
        assert_eq!(table.numberOfColumns(), 1);
        assert!(table.headerView().is_none());
        assert!(!scroll.isHidden());
        let button = |title: &str| {
            subviews
                .iter()
                .filter_map(|view| view.downcast::<NSButton>().ok())
                .find(|button| button.title().to_string() == title)
                .unwrap_or_else(|| panic!("Missing {title} button"))
        };
        let add = button("+ Add remote");
        let create = button("+ Create VM");
        let remove = button("Remove…");
        let details = button("Details…");
        assert_eq!(table.doubleAction(), Some(sel!(connectClickedMachine:)));
        assert!(
            !subviews
                .iter()
                .filter_map(|v| v.downcast::<NSButton>().ok())
                .any(|button| button.title().to_string() == "Open machine →")
        );
        let menu = table
            .menu()
            .expect("machine settings are available by right-click");
        assert!(menu.itemWithTitle(&text("Manage machine…")).is_some());
        let open_details = || menu.performActionForItemAtIndex(0);
        let back = button("‹ Machines");
        let assert_no_text_button_overlap = || {
            for label in subviews
                .iter()
                .filter_map(|v| v.downcast::<NSTextField>().ok())
            {
                if label.isHidden() || label.stringValue().is_empty() {
                    continue;
                }
                for button in subviews
                    .iter()
                    .filter_map(|v| v.downcast::<NSButton>().ok())
                {
                    if button.isHidden() {
                        continue;
                    }
                    let a = label.frame();
                    let b = button.frame();
                    let overlap = a.origin.x < b.origin.x + b.size.width
                        && b.origin.x < a.origin.x + a.size.width
                        && a.origin.y < b.origin.y + b.size.height
                        && b.origin.y < a.origin.y + a.size.height;
                    assert!(
                        !overlap,
                        "Text {:?} overlaps button {:?}",
                        label.stringValue(),
                        button.title()
                    );
                }
            }
        };
        assert!(!add.isHidden());
        assert!(!create.isHidden());
        assert!(remove.isHidden());
        let start = button("Start VM");
        let connect = button("Connect");
        assert!(connect.isHidden(), "a stopped VM needs to start first");
        assert!(!start.isHidden());
        assert_eq!(start.frame().origin.x, create.frame().origin.x);
        assert_eq!(start.frame().size.width, create.frame().size.width);
        assert_eq!(start.alignment(), NSTextAlignment::Center);
        assert_eq!(create.alignment(), NSTextAlignment::Center);
        if create.isEnabled() {
            assert_eq!(start.keyEquivalent().to_string(), "\r");
        }
        assert_no_text_button_overlap();
        assert!(!details.isHidden());
        unsafe { details.performClick(None) };
        assert!(scroll.isHidden());
        assert!(!back.isHidden());
        assert!(!remove.isHidden());
        assert!(!start.isHidden());
        assert!(connect.isHidden());
        assert!(button("Set up access…").isHidden());
        let has_visible_text = |message: &str| {
            subviews
                .iter()
                .filter_map(|view| view.downcast::<NSTextField>().ok())
                .any(|label| !label.isHidden() && label.stringValue().to_string().contains(message))
        };
        let has_field_label = |title: &str| {
            subviews
                .iter()
                .filter_map(|view| view.downcast::<NSTextField>().ok())
                .any(|field| {
                    !field.isEditable()
                        && !field.isHidden()
                        && field.stringValue().to_string() == title
                })
        };
        assert!(has_field_label("Guest username"));
        assert!(has_visible_text("VM status: Stopped"));
        assert!(has_visible_text("Access: Automatic setup"));
        assert_no_text_button_overlap();
        if start.isEnabled() {
            let helper = root.join("Runtime/Contents/MacOS/omarchy-vm-helper");
            let scripts = root.join("Runtime/Contents/Resources/scripts");
            std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
            std::fs::create_dir_all(&scripts).unwrap();
            std::fs::write(
                scripts.join("run-qemu-gpu.sh"),
                r#"#!/bin/bash
script_dir=$(cd "$(dirname "$0")" && pwd -P)
args=(
  -device "virtio-gpu-gl-pci,id=omarchy-gpu"
  -display "cocoa,gl=on,show-cursor=on,zoom-to-fit=on,full-screen=$full_screen,full-grab=on,immersive=$immersive,swap-opt-cmd=off"
)
trap 'exit 0' TERM
echo '[qemu-gpu] Ready. fixture' >&2
while :; do sleep 0.1; done
"#,
            )
            .unwrap();
            let runtime = delegate
                .ivars()
                .borrow_mut()
                .as_mut()
                .unwrap()
                .machines
                .hold_vm_runtime_preparation();
            unsafe { start.performClick(None) };
            let progress = subviews
                .iter()
                .find(|view| {
                    view.accessibilityLabel()
                        .is_some_and(|label| label.to_string() == "Machine operation in progress")
                })
                .unwrap();
            assert!(!progress.isHidden());
            assert!(!has_field_label("Guest username"));
            assert!(has_visible_text("VM status: Starting"));
            assert!(has_visible_text("Starting your VM"));
            assert!(!start.isEnabled());
            assert!(connect.isHidden());
            runtime.send(Ok(helper)).unwrap();
            pump_until(&delegate, || has_visible_text("VM status: Running"));
            assert!(start.isHidden());
            assert!(connect.isEnabled());
            assert!(progress.isHidden());

            assert_no_text_button_overlap();
        }
        unsafe { remove.performClick(None) };
        assert_eq!(table.numberOfRows(), 1, "removal requires confirmation");
        assert!(vm_dir.exists());
        assert!(!has_field_label("Guest username"));
        assert!(has_visible_text("permanently delete its disk"));
        let cancel = button("Cancel");
        assert!(!cancel.isHidden());
        assert_eq!(cancel.keyEquivalent().to_string(), "\r");
        assert!(remove.keyEquivalent().is_empty());
        assert!(start.isHidden() && connect.isHidden());
        assert_no_text_button_overlap();
        let enter = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown, NSPoint::ZERO, NSEventModifierFlags::empty(), 0.,
            panel.windowNumber(), None, &text("\r"), &text("\r"), false, 36,
        ).unwrap();
        assert!(panel.performKeyEquivalent(&enter));
        assert!(scroll.isHidden(), "Cancel returns to machine details");
        assert!(cancel.isHidden());
        assert!(vm_disk.exists());
        unsafe { back.performClick(None) };
        assert!(!scroll.isHidden());
        open_details();
        unsafe {
            remove.performClick(None);
            remove.performClick(None);
        };
        assert_eq!(table.numberOfRows(), 0);
        assert!(scroll.isHidden(), "empty state has no reserved list space");
        assert!(connect.isHidden(), "empty list has nothing to connect to");
        assert_eq!(panel.contentView().unwrap().frame().size.height, 356.);
        assert!(!add.isHidden());
        assert!(!create.isHidden());
        assert!(!vm_dir.exists(), "removing a VM deletes its disk files");
        assert_no_text_button_overlap();
        let input = subviews
            .iter()
            .filter_map(|view| view.downcast::<NSTextField>().ok())
            .find(|field| field.isEditable())
            .unwrap();
        for destination in ["studio", "user@backup"] {
            // These buttons target the retained delegate and accept an object sender.
            unsafe { add.performClick(None) };
            let save = button("Save Machine");
            assert!(!save.isHidden());
            assert_eq!(save.keyEquivalent().to_string(), "\r");
            assert!(has_field_label("SSH destination"));
            let editor = input.currentEditor().expect("Add Remote focuses the input");
            editor.setString(&text(destination));
            assert!(scroll.isHidden());
            assert!(add.isHidden());
            assert!(button("Connect").isHidden());
            assert!(!back.isHidden());
            assert_no_text_button_overlap();
            unsafe { save.performClick(None) };
            assert!(!has_field_label("SSH destination"));
            assert!(!button("Connect").isHidden());
            assert!(has_visible_text(
                "SSH machine saved. Connect to load its apps."
            ));
            unsafe { back.performClick(None) };
            assert!(!scroll.isHidden());
            assert!(!connect.isHidden());
            assert!(connect.isEnabled());
            assert_no_text_button_overlap();
        }
        assert_eq!(table.numberOfRows(), 2);
        let saved = crate::machine_store::load(&machine_path).unwrap();
        assert_eq!(saved[0].address(), "studio");
        assert_eq!(saved[1].address(), "user@backup");
        Host::parse("studio")
            .unwrap()
            .save_to(&target_path)
            .unwrap();
        delegate.refresh(sel!(refresh:), None);
        open_details();
        assert!(remove.isEnabled());
        unsafe {
            remove.performClick(None);
            remove.performClick(None);
        };
        assert_eq!(table.numberOfRows(), 1);
        assert!(
            !scroll.isHidden(),
            "removing a machine returns to the list even when others remain"
        );
        assert!(remove.isHidden());
        assert_no_text_button_overlap();
        let saved = crate::machine_store::load(&machine_path).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].address(), "studio");
        assert_eq!(Host::load_from(&target_path).unwrap().name(), "studio");
        assert_eq!(table.selectedRow(), 0);
        open_details();
        unsafe {
            remove.performClick(None);
            remove.performClick(None);
        };
        assert_eq!(table.numberOfRows(), 0);
        assert!(!remove.isEnabled());
        assert!(
            crate::machine_store::load(&machine_path)
                .unwrap()
                .is_empty()
        );
        assert_eq!(std::fs::read_to_string(&target_path).unwrap(), "");
        delegate.with(|c| assert!(c.launcher.host.is_none()));
        delegate.refresh(sel!(refresh:), None);
        assert_eq!(table.numberOfRows(), 0);
        if create.isEnabled() {
            assert_eq!(create.title().to_string(), "Set up Omarchy");
            assert!(create.isBordered());
            assert_eq!(create.keyEquivalent().to_string(), "\r");
            unsafe { create.performClick(None) };
            assert_eq!(input.stringValue().to_string(), "Omarchy");
            let save_vm = button("Create and start VM");
            assert!(!save_vm.isHidden());
            assert!(save_vm.isBordered());
            assert_eq!(save_vm.keyEquivalent().to_string(), "\r");
            assert!(scroll.isHidden());
            assert_eq!(panel.contentView().unwrap().frame().size.height, 364.);
            assert!(has_visible_text("Start Docker Desktop"));
            assert!(has_visible_text("GiB memory"));
            assert!(
                input.isHidden(),
                "the default review keeps advanced fields collapsed"
            );
            assert_no_text_button_overlap();
            assert!(!has_field_label("VM name"));
            let customize = button("Customize settings…");
            unsafe { customize.performClick(None) };
            assert_eq!(panel.contentView().unwrap().frame().size.height, 540.);
            let password = subviews
                .iter()
                .find_map(|view| view.downcast::<NSSecureTextField>().ok())
                .unwrap();
            assert!(!password.isHidden());
            for label in ["VM name", "Guest username", "Guest password (optional)"] {
                assert!(has_field_label(label), "Missing {label}");
            }
            assert_no_text_button_overlap();
            password.setStringValue(&text("discard-me"));
            input.setStringValue(&text("Test VM"));
            unsafe { customize.performClick(None) };
            assert!(has_visible_text("Test VM"));
            assert!(password.isHidden());
            assert!(!has_field_label("Guest password (optional)"));
            unsafe { customize.performClick(None) };
            assert_eq!(password.stringValue().to_string(), "discard-me");
            assert_eq!(input.stringValue().to_string(), "Test VM");
            assert_eq!(back.title().to_string(), "‹ Setup");
            unsafe { back.performClick(None) };
            assert!(scroll.isHidden());
            assert_eq!(panel.contentView().unwrap().frame().size.height, 356.);
            assert_eq!(password.stringValue().to_string(), "");
            unsafe { create.performClick(None) };
            assert_eq!(input.stringValue().to_string(), "Omarchy");
            if let Some(data) = std::env::var_os("OMSUBSYS_TEST_PROVISION_CACHE") {
                let data = std::path::PathBuf::from(data);
                assert!(
                    crate::config::vm_ssh_directory().starts_with(&data),
                    "Use a temporary HOME inside the VM test directory."
                );
                delegate.with(|controller| controller.machines.use_vm_data_directory(data.clone()));
                unsafe { save_vm.performClick(None) };
                assert_eq!(table.numberOfRows(), 1);
                let machine = crate::machine_store::load(&machine_path).unwrap().remove(0);
                let target = machine.host().unwrap();
                let mut previous = Vec::new();
                pump_until_timeout(&delegate, Duration::from_secs(600), || {
                    let feedback: Vec<_> = subviews
                        .iter()
                        .filter_map(|view| view.downcast::<NSTextField>().ok())
                        .filter(|field| !field.isEditable())
                        .map(|field| field.stringValue().to_string())
                        .collect();
                    if feedback != previous {
                        eprintln!("VM setup status: {feedback:?}");
                        previous.clone_from(&feedback);
                    }
                    assert!(
                        !feedback
                            .iter()
                            .any(|label| label.contains("finish Set up access.")
                                || label.contains("Click Start VM to retry.")
                                || label.contains("Sign in to Omarchy.")
                                || label.contains("VM stopped.")
                                || label.starts_with("Omarchy stopped")
                                || label.contains("run mode configuration")
                                || label.contains("Startup details:")),
                        "{feedback:?}"
                    );
                    let connected = Host::load_from(&target_path)
                        .is_ok_and(|host| host.name() == target.name());
                    if connected {
                        assert!(
                            feedback
                                .iter()
                                .any(|label| label.starts_with("Connected to")),
                            "{feedback:?}"
                        );
                    }
                    connected
                });
                assert!(
                    !panel.isVisible(),
                    "successful VM connection closes Manage Machines"
                );
                delegate.with(|c| {
                    assert!(
                        c.show_launchpad_after_prompt || c.launcher.window.isVisible(),
                        "successful VM connection queues the launchpad"
                    );
                });
                pump_until(&delegate, || window(mtm, "omsubsys").is_some());
                delegate.with(|controller| {
                    controller
                        .launcher
                        .search
                        .setStringValue(&text("google-chrome.desktop"));
                    assert_eq!(
                        controller
                            .launcher
                            .selection()
                            .expect("stock Chrome app")
                            .id,
                        "google-chrome.desktop"
                    );
                });
                delegate.choose(sel!(chooseApp:), None);
                pump_until(&delegate, || {
                    app.windows().iter().any(|window| {
                        window.isVisible() && window.title().to_string().contains("Google Chrome")
                    })
                });
                SESSIONS.with_borrow_mut(Vec::clear);
                let workspace = machine
                    .vm_storage(crate::config::platform(), &data.join("VMs"))
                    .unwrap()
                    .unwrap();
                use std::os::unix::fs::PermissionsExt;
                let password = workspace.join("shell/guest-password");
                assert_eq!(
                    password.metadata().unwrap().permissions().mode() & 0o777,
                    0o600
                );
                assert_eq!(
                    std::fs::read_to_string(password).unwrap().trim_end().len(),
                    32
                );
                assert!(remove.isEnabled());
                unsafe {
                    remove.performClick(None);
                    remove.performClick(None);
                };
                assert_eq!(table.numberOfRows(), 0);
                println!(
                    "Create and start VM provisioned a guest with form defaults, loaded its apps, and opened Google Chrome."
                );
            }
        }
        panel.close();
        std::fs::remove_dir_all(root).unwrap();
        println!(
            "Manage Machines removes saved profiles and VM disk data, and clears the current target."
        );
    }

    fn record_launch(host: &Host, app: &remote::App) -> Result<(), String> {
        println!("Launch request {} {}", host.name(), app.id);
        std::fs::write(Host::path().with_extension("launch"), &app.id)
            .map_err(|error| error.to_string())
    }

    pub fn playground() {
        run_with(record_launch, NSApplicationActivationPolicy::Regular);
    }

    pub fn catalogue() {
        let mtm = MainThreadMarker::new().unwrap();
        let app = NSApplication::sharedApplication(mtm);
        // Saved SSH alias, no current target, same state as first-run Save Machine.
        let studio = crate::machine_store::Machine::from_host(&Host::parse("studio").unwrap());
        crate::machine_store::save(&Host::path().with_extension("machines.json"), &[studio])
            .unwrap();
        let delegate = setup(mtm, Host::load(), record_launch, Host::path());
        app.finishLaunching();
        let menu = delegate
            .ivars()
            .borrow()
            .as_ref()
            .unwrap()
            ._status_item
            .menu(mtm)
            .unwrap();
        let setup = menu.itemWithTitle(&text("Set Up omsubsys…")).unwrap();
        assert!(setup.isEnabled());
        menu.performActionForItemAtIndex(menu.indexOfItem(&setup));
        assert!(window(mtm, "Manage Machines").is_some());
        assert!(window(mtm, "omsubsys").is_none());
        delegate.with(|c| {
            assert!(c.launcher.host.is_none());
            c.show_launchpad_after_prompt = false;
            c.machines.connect(false);
        });
        let selected = || {
            let mut id = None;
            delegate.with(|c| id = c.launcher.selection().map(|app| app.id));
            id
        };
        pump_until(&delegate, || Host::load().is_ok());
        assert_eq!(selected().as_deref(), Some("calc.desktop"));
        assert!(window(mtm, "Manage Machines").is_none());
        delegate.with(|c| {
            assert!(
                c.launcher.window.isVisible(),
                "first SSH connection opens omsubsys"
            );
            assert!(c.reachability.state() == Connection::Online);
            assert_eq!(c.launcher.machine_name(), "studio");
            c.launcher.search.setStringValue(&text("missing"));
        });
        assert!(selected().is_none());
        delegate.choose(sel!(chooseApp:), None);
        let receipt = Host::path().with_extension("launch");
        assert!(!receipt.exists());
        delegate.with(|c| {
            c.launcher.search.setStringValue(&text("C"));
            c.launcher.move_selection(1);
        });
        delegate.choose(sel!(chooseApp:), None);
        assert_eq!(std::fs::read_to_string(receipt).unwrap(), "code.desktop");
        delegate.with(|c| c.launcher.search.setStringValue(&text("paint")));
        assert!(selected().is_none());
        std::fs::write(
            Host::path().with_file_name("apps.tsv"),
            "paint.desktop\tPaint\n",
        )
        .unwrap();
        delegate.refresh(sel!(refresh:), None);
        pump_until(&delegate, || selected().as_deref() == Some("paint.desktop"));
        println!("Catalogue search, miss, selection, launch request and Refresh passed.");
    }

    pub fn vm_connect() {
        let mtm = MainThreadMarker::new().unwrap();
        let app = NSApplication::sharedApplication(mtm);
        let path = Host::path();
        std::fs::write(
            path.with_file_name("apps.tsv"),
            "calc.desktop\tCalculator\n",
        )
        .unwrap();
        let state = path.with_file_name("vm-state");
        let attempts = path.with_file_name("catalogue-attempts");
        std::fs::write(&attempts, "").unwrap();
        let host = Host::parse("vm://omarchy:2222").unwrap();
        let machine = crate::machine_store::Machine::from_host(&host);
        crate::machine_store::save(&path.with_extension("machines.json"), &[machine]).unwrap();
        let delegate = setup(mtm, Host::load(), record_launch, path.clone());
        app.finishLaunching();
        let count = || {
            std::fs::read_to_string(&attempts)
                .unwrap_or_default()
                .lines()
                .count()
        };
        let feedback = || {
            window(mtm, "Manage Machines")
                .unwrap()
                .contentView()
                .unwrap()
                .subviews()
                .iter()
                .filter_map(|view| view.downcast::<NSTextField>().ok())
                .filter(|label| !label.isHidden())
                .map(|label| label.stringValue().to_string())
                .collect::<Vec<_>>()
        };
        delegate.with(|c| {
            c.show_launchpad_after_prompt = false;
            c.machines.present();
        });
        let connect = window(mtm, "Manage Machines")
            .unwrap()
            .contentView()
            .unwrap()
            .subviews()
            .iter()
            .filter_map(|view| view.downcast::<NSButton>().ok())
            .find(|button| button.title().to_string() == "Connect")
            .unwrap();
        let setup_message = if remote::guest_server::enabled() {
            "Install the guest server"
        } else {
            "install the bridge agent"
        };
        for (index, (condition, message)) in [
            ("missing-agent", setup_message),
            ("denied", "Permission denied"),
        ]
        .into_iter()
        .enumerate()
        {
            std::fs::write(&state, condition).unwrap();
            assert!(connect.isEnabled());
            unsafe { connect.performClick(None) };
            pump_until(&delegate, || {
                feedback().iter().any(|label| label.contains(message))
            });
            assert_eq!(count(), index + 1, "access failure was retried");
            assert!(Host::load_from(&path).is_err());
        }
        std::fs::write(&state, "booting").unwrap();
        unsafe { connect.performClick(None) };
        let wait_for_retry = |expected| {
            pump_until(&delegate, || {
                assert!(window(mtm, "omsubsys").is_none());
                assert!(Host::load_from(&path).is_err());
                assert!(!connect.isEnabled());
                let labels = feedback();
                assert!(
                    labels.iter().any(|label| label.starts_with("Connecting to")
                        || label.starts_with("Waiting for")),
                    "VM showed a startup failure before it was ready: {labels:?}"
                );
                count() >= expected
            });
        };
        wait_for_retry(4);
        std::fs::write(&state, "starting-desktop").unwrap();
        wait_for_retry(6);
        std::fs::write(&state, "ready").unwrap();
        let catalogue_visible = || {
            let mut ready = false;
            delegate.with(|c| {
                ready = c.launcher.window.isVisible()
                    && c.launcher
                        .selection()
                        .is_some_and(|app| app.id == "calc.desktop");
            });
            ready
        };
        pump_until(&delegate, catalogue_visible);
        assert!(window(mtm, "Manage Machines").is_none());
        assert_eq!(Host::load_from(&path).unwrap().name(), host.name());
        let connected_attempts = count();
        assert_eq!(connected_attempts, 7, "reuse the successful catalogue");

        // Restore an already selected VM with SSH available before Xwayland.
        std::fs::write(&state, "starting-desktop").unwrap();
        delegate.with(|c| {
            c.launcher.window.orderOut(None);
            c.configure(Host::load_from(&path));
            c.show_launchpad_after_prompt = true;
        });
        pump_until(&delegate, || {
            assert!(window(mtm, "omsubsys").is_none());
            count() >= connected_attempts + 2
        });
        std::fs::write(&state, "ready").unwrap();
        pump_until(&delegate, catalogue_visible);
        println!(
            "Connect waits for SSH and Xwayland, reports access failures, and restores the saved VM catalogue."
        );
    }

    pub fn offline() {
        let mtm = MainThreadMarker::new().unwrap();
        let app = NSApplication::sharedApplication(mtm);
        let delegate = setup(mtm, Host::load(), open_in_process, Host::path());
        app.finishLaunching();
        delegate.with(|c| {
            assert_eq!(
                c.status_menu.connection.stringValue().to_string(),
                "●  Checking…"
            );
            assert!(!c.status_menu.open.isEnabled());
        });
        assert_offline(&delegate, &app);
    }
    fn assert_offline(delegate: &Delegate, app: &NSApplication) {
        let status = delegate
            .ivars()
            .borrow()
            .as_ref()
            .unwrap()
            .status_menu
            .connection
            .clone();
        pump_until(delegate, || {
            status.stringValue().to_string() == "●  Offline"
        });
        delegate.show(sel!(showExistingManager:), None);
        assert!(
            !delegate
                .reopen(
                    sel!(applicationShouldHandleReopen:hasVisibleWindows:),
                    app,
                    false.into(),
                )
                .as_bool()
        );
        delegate.with(|c| {
            assert!(!c.status_menu.open.isEnabled());
            assert!(!c.status_menu.unlock.isEnabled());
            assert!(!c.launcher.window.isVisible());
            assert!(c.launcher.selection().is_none());
            let count = SESSIONS.with_borrow(Vec::len);
            c.launch().unwrap();
            assert_eq!(SESSIONS.with_borrow(Vec::len), count);
        });
    }
    fn pixel(window: &NSWindow) -> Option<[u8; 4]> {
        let content = window.contentView()?;
        let image = content.downcast_ref::<NSImageView>()?.image()?;
        let reps = image.representations();
        let rep = reps.firstObject()?;
        let rep = rep.downcast_ref::<NSBitmapImageRep>()?;

        // The view retains the NSImage and bitmap representation for this sample.
        Some(unsafe { *rep.bitmapData().cast::<[u8; 4]>() })
    }
    pub fn live(id: &str) {
        let mtm = MainThreadMarker::new().unwrap();
        let app = NSApplication::sharedApplication(mtm);
        let delegate = setup(mtm, Host::load(), open_in_process, Host::path());
        app.finishLaunching();
        pump_until(&delegate, || {
            let mut found = false;
            delegate.with(|c| {
                c.launcher.search.setStringValue(&text(id));
                found = c.launcher.selection().is_some_and(|a| a.id == id);
            });
            found
        });
        delegate.choose(sel!(chooseApp:), None);
        let expected_title = std::env::var("OMSUBSYS_TEST_WINDOW_TITLE").ok();
        let mut rendered_window = None;
        pump_until(&delegate, || {
            app.windows().iter().any(|w| {
                let Some(view) = w.contentView() else {
                    return false;
                };
                let Some(image) = view
                    .downcast_ref::<NSImageView>()
                    .and_then(NSImageView::image)
                else {
                    return false;
                };
                if w.isVisible()
                    && image.size().width > 0.
                    && image.size().height > 0.
                    && expected_title
                        .as_ref()
                        .is_none_or(|title| *title == w.title().to_string())
                {
                    println!(
                        "Rendered {} ({} × {})",
                        w.title(),
                        image.size().width,
                        image.size().height
                    );
                    rendered_window = Some(w);
                    true
                } else {
                    false
                }
            })
        });
        let w = rendered_window.unwrap();
        if std::env::var_os("OMSUBSYS_TEST_CLICK_PROBE").is_some() {
            let ready = "omsubsys click probe ready - Chromium";
            let passed = "omsubsys click probe passed - Chromium";
            pump_until(&delegate, || window(mtm, ready).is_some());
            let probe = window(mtm, ready).unwrap();
            let view = probe.contentView().unwrap();
            let size = view.bounds().size;
            let y = if std::env::var_os("OMSUBSYS_TEST_CLICK_BOTTOM_EDGE").is_some() {
                size.height / 20.
            } else {
                size.height / 2.
            };
            for ty in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
                let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    ty, NSPoint::new(size.width / 2., y), NSEventModifierFlags::empty(),
                    0., probe.windowNumber(), None, 0, 1, 1.).unwrap();
                probe.sendEvent(&event);
            }
            pump_until(&delegate, || window(mtm, passed).is_some());
            println!("Chromium handled the AppKit click.");
        }
        if std::env::var_os("OMSUBSYS_TEST_POINTER_BURST").is_some() {
            pointer_burst(&w);
            let start = Instant::now();
            pump_until(&delegate, || {
                assert!(w.isVisible(), "viewer detached during pointer burst");
                start.elapsed() > Duration::from_secs(2)
            });
        }
        if std::env::var_os("OMSUBSYS_TEST_TILED_RESIZE").is_some() {
            let view = w.contentView().unwrap().downcast::<NSImageView>().unwrap();
            for (width, height) in [(840, 680), (1024, 768)] {
                w.setContentSize(objc2_foundation::NSSize::new(width as f64, height as f64));
                pump_until(&delegate, || {
                    view.image()
                        .and_then(|image| image.representations().firstObject())
                        .is_some_and(|rep| rep.pixelsWide() == width && rep.pixelsHigh() == height)
                });
                println!("Mac resize delivered a {width} × {height} source bitmap.");
            }
        }
        if std::env::var_os("OMSUBSYS_TEST_SINGLE_WINDOW").is_some() {
            delegate.choose(sel!(chooseApp:), None);
            let start = Instant::now();
            pump_until(&delegate, || {
                let viewers: Vec<_> = app
                    .windows()
                    .iter()
                    .filter(|w| {
                        w.isVisible()
                            && w.contentView()
                                .is_some_and(|view| view.downcast_ref::<NSImageView>().is_some())
                    })
                    .map(|w| w.title().to_string())
                    .collect();
                assert_eq!(viewers, [w.title().to_string()]);
                start.elapsed() >= Duration::from_secs(1)
            });
            println!("Exactly one viewer opened.");
        }
    }
    fn pointer_burst(w: &NSWindow) {
        w.makeKeyAndOrderFront(None);
        let view = w.contentView().unwrap();
        let app = NSApplication::sharedApplication(w.mtm());
        let deadline = Instant::now() + Duration::from_secs(3);
        while !w.isKeyWindow() {
            assert!(Instant::now() < deadline, "viewer did not become key");
            if let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&NSDate::dateWithTimeIntervalSinceNow(0.01)),
                unsafe { objc2_foundation::NSDefaultRunLoopMode },
                true,
            ) {
                app.sendEvent(&e);
            }
        }
        for i in 0..4096 {
            let e = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                NSEventType::MouseMoved, NSPoint::new(view.bounds().size.width / 2. + f64::from(i % 8),
                    view.bounds().size.height / 2.), NSEventModifierFlags::empty(), 0., w.windowNumber(), None, i as isize, 0, 0.).unwrap();
            view.mouseMoved(&e);
        }
    }
    pub fn guest_server_fixture(bundle: &std::path::Path) {
        use omsubsys::messages::Input;
        use remote::guest_server as guest;

        fn wait<T: Send + 'static>(task: remote::Task<T>) -> Result<T, String> {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                if let Some(result) = task.poll() {
                    return result;
                }
                assert!(Instant::now() < deadline, "guest control task stalled");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn await_pixel(stream: &remote::WindowStream, expected: [u8; 4]) {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let update = stream.poll().unwrap().expect("stream ended before frame");
                if let Some((_, _, pixels)) = update.frame
                    && pixels.starts_with(&expected)
                {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "guest frame never matched {expected:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        let host = Host::load().unwrap();
        wait(remote::install_linux_bundle(&host, bundle, Some(guest::revision())).unwrap())
            .unwrap();
        let app = wait(remote::catalogue(&host).unwrap())
            .unwrap()
            .into_iter()
            .find(|app| app.id == "omsubsys-fixture.desktop")
            .unwrap();
        let first = wait(guest::attach(&host, &app, None).unwrap()).unwrap();
        let old_target = first.target.clone();
        let stream = first.stream(crate::config::platform(), &host).unwrap();
        await_pixel(&stream, [255, 0, 0, 255]);
        stream.send_input(vec![
            Input::Key {
                keysym: 97,
                pressed: true,
            },
            Input::Key {
                keysym: 97,
                pressed: false,
            },
        ]);
        await_pixel(&stream, [0, 255, 0, 255]);
        let same = wait(guest::attach(&host, &app, Some(old_target.clone())).unwrap()).unwrap();
        assert_eq!(same.target, old_target);
        let control = guest::hold(&host, old_target.clone()).unwrap();
        // The viewer's control connection prevents the two-second idle exit.
        std::thread::sleep(Duration::from_secs(3));
        assert!(control.poll().is_none());
        let still_same =
            wait(guest::attach(&host, &app, Some(old_target.clone())).unwrap()).unwrap();
        assert_eq!(still_same.target, old_target);
        drop(control);
        drop(stream);

        // With no control connections the server exits and invalidates handles.
        std::thread::sleep(Duration::from_secs(3));
        let error = wait(guest::close(&host, old_target.clone()).unwrap()).unwrap_err();
        assert!(error.contains("restarted"), "{error}");
        let reattached =
            wait(guest::attach(&host, &app, Some(old_target.clone())).unwrap()).unwrap();
        let current = reattached.target.clone();
        assert_ne!(old_target, current);
        let stream = reattached.stream(crate::config::platform(), &host).unwrap();
        await_pixel(&stream, [0, 255, 0, 255]);
        wait(guest::close(&host, current).unwrap()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while stream.poll().unwrap().is_some() {
            assert!(Instant::now() < deadline, "guest window did not close");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mtm = MainThreadMarker::new().unwrap();
        let mac = NSApplication::sharedApplication(mtm);
        mac.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        mac.finishLaunching();
        let delegate = setup(mtm, Ok(host.clone()), open_in_process, Host::path());
        open_in_process(&host, &app).unwrap();
        let title = "omsubsys fixture";
        pump_until(&delegate, || window(mtm, title).is_some());
        let before = window(mtm, title).unwrap();
        assert_eq!(host.name(), "omsubsys-fixture");
        let mut restart = host.ssh_command();
        restart.arg(format!(
            r#"pkill -TERM -f "^$HOME/.local/bin/launchpad-server-{} _serve$""#,
            guest::revision()
        ));
        assert!(
            restart.status().unwrap().success(),
            "fixture daemon did not stop"
        );
        pump_until(&delegate, || {
            window(mtm, title).is_some_and(|after| {
                after.windowNumber() != before.windowNumber()
                    && pixel(&after) == Some([255, 0, 0, 255])
            })
        });
        assert!(
            !before.isVisible(),
            "previous viewer remained visible after reattach"
        );
        window(mtm, title).unwrap().close();
        pump_until(&delegate, || SESSIONS.with_borrow(Vec::is_empty));

        let path = Host::path().with_extension("guest-server");
        std::fs::remove_file(path).unwrap();
        assert!(
            wait(remote::catalogue(&host).unwrap())
                .unwrap()
                .iter()
                .any(|entry| entry.id == app.id)
        );
        println!(
            "Guest server checksum install, catalogue, frames, input, reconnect, live viewer restart, close and rollback passed."
        );
    }

    pub fn smoke() {
        let mtm = MainThreadMarker::new().unwrap();
        let app = NSApplication::sharedApplication(mtm);
        let delegate = setup(
            mtm,
            Host::parse("omsubsys-fixture"),
            open_in_process,
            Host::path(),
        );
        app.finishLaunching();
        if std::env::var_os("OMSUBSYS_TEST_DOCK_ONLY").is_some() {
            dock_smoke(&delegate);
            return;
        }
        let mut found = false;
        pump_until(&delegate, || {
            delegate.with(|c| {
                let l = &mut c.launcher;
                l.search.setStringValue(&text("omsubsys smoke"));
                found = l
                    .selection()
                    .is_some_and(|a| a.id == "omsubsys-fixture.desktop");
            });
            found
        });
        if let Some(outage) = std::env::var_os("OMSUBSYS_FIXTURE_OUTAGE") {
            // Block new connections while the catalogue's SSH master remains open.
            delegate.with(|c| assert!(c.launcher.window.isVisible()));
            let outage = std::path::PathBuf::from(outage);
            std::fs::write(&outage, []).unwrap();
            assert_offline(&delegate, &app);
            std::fs::remove_file(outage).unwrap();
            pump_until(&delegate, || {
                let mut ready = false;
                delegate.with(|c| {
                    ready = c.status_menu.open.isEnabled() && c.launcher.selection().is_some();
                });
                ready
            });
            delegate.show(sel!(showExistingManager:), None);
            delegate.with(|c| assert!(c.launcher.window.isVisible()));
            println!("omsubsys stayed closed during the SSH outage and reopened after recovery.");
        }
        let start = Instant::now();
        delegate.choose(sel!(chooseApp:), None);
        delegate.choose(sel!(chooseApp:), None);
        assert_eq!(
            SESSIONS.with_borrow(Vec::len),
            1,
            "duplicate launch while opening"
        );
        pump_until(&delegate, || window(mtm, "omsubsys fixture").is_some());
        let w = window(mtm, "omsubsys fixture").unwrap();
        delegate.choose(sel!(chooseApp:), None);
        assert_eq!(
            SESSIONS.with_borrow(Vec::len),
            1,
            "duplicate launch after opening"
        );
        assert_eq!(pixel(&w), Some([255, 0, 0, 255]));
        println!(
            "Launch to AppKit frame: {:?}, 24576 RGBA bytes",
            start.elapsed()
        );
        delegate.with(|c| {
            c.launcher.window.close();
        });
        assert!(w.isVisible());
        let event = |ty| {
            NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            ty,NSPoint::ZERO,NSEventModifierFlags::empty(),0.,w.windowNumber(),None,&text("a"),&text("a"),false,0).unwrap()
        };
        w.makeKeyAndOrderFront(None);
        let view = w.contentView().unwrap();
        pointer_burst(&w);
        let start = Instant::now();
        view.keyDown(&event(NSEventType::KeyDown));
        view.keyUp(&event(NSEventType::KeyUp));
        pump_until(&delegate, || pixel(&w) == Some([0, 255, 0, 255]));
        println!("AppKit key to changed bitmap: {:?}", start.elapsed());
        pump_until(&delegate, || window(mtm, "omsubsys dialog").is_some());
        let dialog = window(mtm, "omsubsys dialog").unwrap();
        // Pin the dialog size so AppKit's restored frame cannot cover both test points.
        let dialog_size = objc2_foundation::NSSize::new(128., 80.);
        dialog.setContentSize(dialog_size);
        w.setContentSize(objc2_foundation::NSSize::new(320., 180.));
        pump_until(&delegate, || {
            let image_size = |window: &NSWindow| {
                window
                    .contentView()
                    .and_then(|v| v.downcast_ref::<NSImageView>()?.image())
                    .map(|image| image.size())
            };
            image_size(&w) == Some(objc2_foundation::NSSize::new(320., 180.))
                && image_size(&dialog) == Some(dialog_size)
        });
        assert_eq!(pixel(&w), Some([0, 255, 0, 255]));
        w.makeKeyAndOrderFront(None);
        let mouse = |ty, point| {
            NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            ty, point,NSEventModifierFlags::empty(),0., w.windowNumber(),None,0,1,1.).unwrap()
        };
        // The focused dialog covers (150, 30) on Linux. The second point is exposed.
        for point in [NSPoint::new(150., 150.), NSPoint::new(275., 40.)] {
            view.mouseDown(&mouse(NSEventType::LeftMouseDown, point));
            view.mouseUp(&mouse(NSEventType::LeftMouseUp, point));
        }
        pump_until(&delegate, || pixel(&w) == Some([255, 255, 0, 255]));
        println!("Resized Linux frame to 320 × 180 and verified click at (275, 140).");
        dialog.close();
        w.close();
        pump_until(&delegate, || SESSIONS.with_borrow(Vec::is_empty));

        // Keep the old AppKit objects alive and reopen the same Linux window.
        delegate.choose(sel!(chooseApp:), None);
        pump_until(&delegate, || {
            window(mtm, "omsubsys fixture")
                .is_some_and(|reopened| pixel(&reopened) == Some([255, 255, 0, 255]))
        });
        assert!(!w.isVisible());
        assert!(!dialog.isVisible());
        println!("Closing the viewers left the Linux app running with its pixels intact.");
        SESSIONS.with_borrow_mut(Vec::clear);
        dock_smoke(&delegate);
    }

    pub fn remote_icon(id: &str) {
        use std::{fs, process::Command};

        let mtm = MainThreadMarker::new().unwrap();
        let host = Host::load().unwrap();
        let app = NSApplication::sharedApplication(mtm);
        let delegate = setup(mtm, Ok(host.clone()), open_in_process, Host::path());
        app.finishLaunching();
        let mut entry = None;
        pump_until(&delegate, || {
            delegate.with(|c| {
                c.launcher.search.setStringValue(&text(id));
                entry = c.launcher.selection().filter(|app| app.id == id);
            });
            entry.is_some()
        });
        let entry = entry.unwrap();
        let icon = entry
            .icon
            .as_deref()
            .expect("expected the remote desktop icon");
        assert!(dock_apps::icon_image(icon).is_some());
        let root =
            std::env::temp_dir().join(format!("launchpad-icon-{}", remote::token().unwrap()));
        let bundle =
            dock_apps::prepare(&root, &std::env::current_exe().unwrap(), &host, &entry).unwrap();
        let resources = bundle.join("Contents/Resources");
        assert_eq!(fs::read(resources.join("App.png")).unwrap(), icon);
        assert!(
            fs::read(resources.join("App.icns"))
                .unwrap()
                .starts_with(b"icns")
        );
        assert!(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict"])
                .arg(bundle)
                .status()
                .unwrap()
                .success()
        );
        fs::remove_dir_all(root).unwrap();
        println!(
            "Fetched and decoded the Linux icon for {id} and installed it in the signed Dock bundle."
        );
    }

    fn dock_smoke(delegate: &Delegate) {
        use objc2_foundation::{NSURL, NSURLLocalizedNameKey};
        use std::{fs, process::Command};

        let ssh_config = std::env::var("OMSUBSYS_FIXTURE_SSH_CONFIG").unwrap();
        let root = std::path::Path::new(&ssh_config)
            .parent()
            .unwrap()
            .join("Remote Apps");
        let source = std::env::current_exe().unwrap();
        let host = Host::parse("omsubsys-fixture").unwrap();
        let app = remote::App {
            id: "omsubsys-fixture.desktop".into(),
            name: "Fixture & Editor".into(),
            icon: None,
        };
        let bundle = dock_apps::prepare(&root, &source, &host, &app).unwrap();
        let renamed = remote::App {
            name: "Renamed Fixture".into(),
            ..app.clone()
        };
        assert_eq!(
            dock_apps::prepare(&root, &source, &host, &renamed).unwrap(),
            bundle
        );
        let url = NSURL::fileURLWithPath(&text(bundle.to_str().unwrap()));
        let mut display_name = None;
        unsafe { url.getResourceValue_forKey_error(&mut display_name, NSURLLocalizedNameKey) }
            .unwrap();
        assert_eq!(
            display_name
                .unwrap()
                .downcast::<NSString>()
                .unwrap()
                .to_string(),
            renamed.name
        );
        assert_ne!(
            dock_apps::bundle_id(&host, &app),
            dock_apps::bundle_id(&Host::parse("another-host").unwrap(), &app),
        );
        assert_ne!(
            dock_apps::bundle_id(&host, &app),
            dock_apps::bundle_id(
                &host,
                &remote::App {
                    id: "other.desktop".into(),
                    ..app.clone()
                }
            ),
        );
        let open = || {
            assert!(
                Command::new("/usr/bin/open")
                    .args([
                        "--env",
                        &format!("OMSUBSYS_FIXTURE_SSH_CONFIG={ssh_config}")
                    ])
                    .args(["--stderr"])
                    .arg(root.join("viewer.log"))
                    .arg(&bundle)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        let running = || {
            NSRunningApplication::runningApplicationsWithBundleIdentifier(&text(
                &dock_apps::bundle_id(&host, &app),
            ))
        };
        open();
        pump_until(delegate, || {
            running().firstObject().is_some_and(|viewer| {
                viewer.isFinishedLaunching()
                    && viewer.activationPolicy() == NSApplicationActivationPolicy::Regular
                    && viewer
                        .localizedName()
                        .is_some_and(|name| name.to_string() == renamed.name)
            })
        });
        let viewer = running().firstObject().unwrap();
        assert_ne!(viewer, NSRunningApplication::currentApplication());
        assert!(
            Command::new("/usr/bin/open")
                .arg(&bundle)
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(running().count(), 1);
        assert_eq!(running().firstObject().unwrap(), viewer);
        assert!(viewer.terminate());
        pump_until(delegate, || viewer.isTerminated());
        fs::remove_dir_all(root).unwrap();
        println!("Launch Services registered and reopened one separate, Dock-visible viewer.");
    }
}
fn main() {
    #[cfg(target_os = "macos")]
    if let Some(entry) = dock_apps::entry() {
        viewer_app::run(entry);
    } else if std::env::var_os("OMSUBSYS_TEST_MANAGE_MACHINES").is_some() {
        objc2::rc::autoreleasepool(|_| ui::manage_machines());
    } else if std::env::var_os("OMSUBSYS_TEST_OFFLINE").is_some() {
        objc2::rc::autoreleasepool(|_| ui::offline());
    } else if config::playground() {
        // Never let a manually exported flag fall back to the checkout's machine list.
        let root = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        assert!(
            config::host_path() == root.join("target.local") && root.join("apps.tsv").is_file(),
            "Launch the isolated profile through scripts/agent-ui"
        );
        if std::env::var_os("OMSUBSYS_TEST_VM_CONNECT").is_some() {
            objc2::rc::autoreleasepool(|_| ui::vm_connect());
        } else if std::env::var_os("OMSUBSYS_TEST_CATALOGUE").is_some() {
            objc2::rc::autoreleasepool(|_| ui::catalogue());
        } else {
            ui::playground();
        }
    } else if let Some(bundle) = std::env::var_os("OMSUBSYS_TEST_GUEST_BUNDLE") {
        ui::guest_server_fixture(std::path::Path::new(&bundle));
    } else if std::env::var_os("OMSUBSYS_FIXTURE_SSH_CONFIG").is_some() {
        objc2::rc::autoreleasepool(|_| ui::smoke());
    } else if let Ok(id) = std::env::var("OMSUBSYS_TEST_ICON_ID") {
        objc2::rc::autoreleasepool(|_| ui::remote_icon(&id));
    } else if let Ok(id) = std::env::var("OMSUBSYS_TEST_DESKTOP_ID") {
        objc2::rc::autoreleasepool(|_| ui::live(&id));
    } else {
        println!("Native fixture available through scripts/test-native.");
    }
}
