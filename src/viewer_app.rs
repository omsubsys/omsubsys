//! AppKit lifecycle for one remote app and all of its captured windows.
use crate::{
    config::{self, Host, HostExt},
    dock_apps::{Entry, icon_image},
    remote::{self, App, Task, Watch, guest_server},
    viewer::Viewer,
};
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::ProtocolObject,
    sel,
};
use objc2_app_kit::{
    NSAlert, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSAutoresizingMaskOptions, NSBorderType, NSFont, NSMenu, NSMenuItem, NSScreen, NSScrollView,
    NSTextView,
};
use objc2_foundation::{
    MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSRunLoop,
    NSRunLoopCommonModes, NSSize, NSString, NSTimer,
};
use std::{
    cell::RefCell,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    process::Command,
    time::{Duration, Instant},
};

pub struct Session {
    pub(crate) host: Host,
    pub(crate) app: App,
    token: String,
    watch: Option<Watch>,
    views: Vec<Viewer>,
    guest: Option<GuestViewer>,
}

impl Session {
    pub fn start(host: Host, app: App, guest_mode: bool) -> Result<Self, String> {
        let token = remote::token().map_err(|e| e.to_string())?;
        // AppKit frames are in logical points. The guest compositor runs at
        // scale 1, so pixels matching those points preserve the host UI size.
        let display = NSScreen::mainScreen(MainThreadMarker::new().expect("main thread"))
            .map(|screen| screen.frame().size)
            .and_then(|size| {
                let (width, height) = (size.width.round() as u32, size.height.round() as u32);
                (640..=8192)
                    .contains(&width)
                    .then_some((width, height))
                    .filter(|(_, height)| (480..=8192).contains(height))
            });
        let (watch, guest) = if guest_mode {
            (None, Some(GuestViewer::start(&host, &app)?))
        } else {
            (Some(remote::watch(&host, &token, &app, display)?), None)
        };
        Ok(Self {
            host,
            app,
            token,
            watch,
            views: Vec::new(),
            guest,
        })
    }

    pub fn reopen(&self) {
        if let Some(view) = self.views.iter().rev().find(|view| view.is_visible()) {
            view.present();
        } else if let Some(view) = self.views.iter().rev().find(|view| view.is_minimized()) {
            view.restore();
        }
    }

    pub fn tick(&mut self, mtm: MainThreadMarker, errors: &mut Vec<String>) -> bool {
        if let Some(guest) = &mut self.guest {
            return match guest.tick(mtm, &self.host, &self.app, &mut self.views, errors) {
                Ok(keep) => keep,
                Err(error) => {
                    errors.push(error);
                    false
                }
            };
        }
        let mut had_views = !self.views.is_empty();
        if let Some(watch) = &self.watch {
            let completed = watch.task.poll();
            for xid in watch.windows.try_iter() {
                if self.views.len() >= 32 {
                    errors.push("Window limit reached for this launch.".into());
                    break;
                }
                match remote::stream(&self.host, &self.token, xid, &self.app) {
                    Ok(stream) => {
                        self.views.push(Viewer::new(mtm, stream));
                        had_views = true;
                    }
                    Err(e) => errors.push(e),
                }
            }
            if let Some(done) = completed {
                if let Err(e) = done {
                    errors.push(e);
                }
                self.watch = None;
                if !had_views && errors.is_empty() {
                    errors.push(format!(
                        "No capturable windows opened for {}.",
                        self.app.name
                    ));
                }
            }
        }
        self.views.retain_mut(|view| match view.tick() {
            Ok(keep) => keep,
            Err(e) => {
                errors.push(e);
                false
            }
        });
        !self.views.is_empty() || (!had_views && self.watch.is_some())
    }
}

struct GuestViewer {
    pending: Option<(Instant, Task<guest_server::Attachment>)>,
    target: Option<guest_server::Target>,
    control: Option<Task<()>>,
    close: Option<(Instant, Task<()>)>,
    retry_at: Option<Instant>,
    failures: u32,
}

impl GuestViewer {
    fn start(host: &Host, app: &App) -> Result<Self, String> {
        Ok(Self {
            pending: Some((Instant::now(), guest_server::attach(host, app, None)?)),
            target: None,
            control: None,
            close: None,
            retry_at: None,
            failures: 0,
        })
    }

    fn retry(&mut self, error: String) -> Result<bool, String> {
        self.failures += 1;
        if self.target.is_none() || self.failures > 4 || error.contains("stale_handle") {
            return Err(error);
        }
        self.retry_at = Some(Instant::now() + Duration::from_secs(u64::from(self.failures)));
        Ok(true)
    }

    fn tick(
        &mut self,
        mtm: MainThreadMarker,
        host: &Host,
        app: &App,
        views: &mut Vec<Viewer>,
        errors: &mut Vec<String>,
    ) -> Result<bool, String> {
        if let Some((started, task)) = &self.close {
            let result = task.poll().or_else(|| {
                (started.elapsed() >= Duration::from_secs(10))
                    .then(|| Err("Timed out requesting remote window close.".into()))
            });
            if let Some(result) = result {
                self.close = None;
                if let Err(error) = result {
                    // Keep the existing viewer usable after a rejected request.
                    errors.push(error);
                }
            }
        }
        if let Some((started, task)) = &self.pending {
            let result = task.poll().or_else(|| {
                (started.elapsed() >= Duration::from_secs(40))
                    .then(|| Err("Timed out waiting for the guest server.".into()))
            });
            if let Some(result) = result {
                self.pending = None;
                let attachment = match result {
                    Ok(attachment) => attachment,
                    Err(error) => return self.retry(error),
                };
                self.target = Some(attachment.target.clone());
                self.control = match guest_server::hold(host, attachment.target.clone()) {
                    Ok(control) => Some(control),
                    Err(error) => return self.retry(error),
                };
                match attachment.stream(config::platform(), host) {
                    Ok(stream) => views.push(Viewer::new(mtm, stream)),
                    Err(error) => {
                        self.control = None;
                        return self.retry(error);
                    }
                }
            }
            return Ok(true);
        }
        if let Some(ready) = self.retry_at {
            if Instant::now() >= ready {
                self.retry_at = None;
                match guest_server::attach(host, app, self.target.clone()) {
                    Ok(task) => self.pending = Some((Instant::now(), task)),
                    Err(error) => return self.retry(error),
                }
            }
            return Ok(true);
        }
        let Some(view) = views.first_mut() else {
            return Ok(false);
        };
        match view.tick() {
            Ok(true) => {
                if let Some(result) = self.control.as_ref().and_then(Task::poll) {
                    views.clear();
                    self.control = None;
                    return self.retry(
                        result
                            .err()
                            .unwrap_or_else(|| "Guest server control connection ended.".into()),
                    );
                }
                if view.is_visible() {
                    self.failures = 0;
                }
                Ok(true)
            }
            Ok(false) => {
                views.clear();
                self.control = None;
                Ok(self.close.is_some())
            }
            Err(error) => {
                views.clear();
                self.control = None;
                self.retry(error)
            }
        }
    }
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Option<Session>>]
    struct ViewerDelegate;

    unsafe impl NSObjectProtocol for ViewerDelegate {}
    unsafe impl NSApplicationDelegate for ViewerDelegate {
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _: &NSApplication, _: bool) -> bool {
            if let Some(session) = self.ivars().borrow().as_ref() {
                session.reopen();
            }
            false
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _: &NSNotification) {
            self.ivars().borrow_mut().take();
        }
    }

    impl ViewerDelegate {
        #[unsafe(method(closeGuestWindow:))]
        fn close_guest_window(&self, _: Option<&objc2::runtime::AnyObject>) {
            let result = {
                let mut session = self.ivars().borrow_mut();
                session.as_mut().and_then(|session| {
                    let guest = session.guest.as_mut()?;
                    if guest.close.is_some() || session.views.is_empty() {
                        return None;
                    }
                    let target = guest.target.clone()?;
                    Some(guest_server::close(&session.host, target).map(|task| {
                        guest.close = Some((Instant::now(), task));
                    }))
                })
            };
            if let Some(Err(error)) = result {
                alert(self.mtm(), &error);
            }
        }

        #[unsafe(method(tick:))]
        fn tick(&self, timer: &NSTimer) {
            let mut errors = Vec::new();
            let keep = self.ivars().borrow_mut().as_mut().is_some_and(|s| s.tick(self.mtm(), &mut errors));
            for error in &errors {
                eprintln!("{error}");
            }
            let guest_mode = self.ivars().borrow().as_ref().is_some_and(|s| s.guest.is_some());
            if keep && guest_mode && !errors.is_empty() {
                alert(self.mtm(), &errors.join("\n"));
            }
            if !keep {
                timer.invalidate();
                if !errors.is_empty() {
                    alert(self.mtm(), &errors.join("\n"));
                }
                NSApplication::sharedApplication(self.mtm()).terminate(None);
            }
        }
    }
);

pub fn run(entry: Result<Entry, String>) {
    let mtm = MainThreadMarker::new().expect("AppKit requires the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    if let Ok(Entry {
        host: host @ Host::LocalVm { .. },
        app: remote_app,
        guest_server: false,
    }) = &entry
        && remote_app.id == "omarchy-terminal.desktop"
    {
        if let Err(error) = open_vm_terminal(host) {
            app.finishLaunching();
            alert(mtm, &error.to_string());
        }
        return;
    }
    let session =
        match entry.and_then(|entry| Session::start(entry.host, entry.app, entry.guest_server)) {
            Ok(session) => session,
            Err(error) => {
                eprintln!("{error}");
                app.finishLaunching();
                alert(mtm, &error);
                return;
            }
        };
    if let Some(icon) = session.app.icon.as_deref().and_then(icon_image) {
        // Set the current image even if macOS cached an earlier bundle icon.
        unsafe { app.setApplicationIconImage(Some(&icon)) };
    }
    let name = session.app.name.clone();
    let guest_mode = session.guest.is_some();
    let delegate: Retained<ViewerDelegate> = unsafe {
        msg_send![
            super(ViewerDelegate::alloc(mtm).set_ivars(RefCell::new(Some(session)))),
            init
        ]
    };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    build_menu(&app, mtm, &name, guest_mode.then_some(&*delegate));
    // The timer's single argument is NSTimer, and the delegate outlives the loop.
    let timer = unsafe {
        NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
            1.0 / 60.0,
            &delegate,
            sel!(tick:),
            None,
            true,
        )
    };
    unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
    app.run();
    timer.invalidate();
}

pub(crate) fn open_vm_terminal(host: &Host) -> io::Result<()> {
    let path = std::env::temp_dir().join(format!("Omarchy-{}.command", remote::token()?));
    let ssh = host.terminal_command();
    let mut script = String::from("#!/bin/sh\n/bin/rm -f -- \"$0\"\nexec /usr/bin/ssh");
    for arg in ssh.get_args() {
        remote::push_shell_arg(&mut script, &arg.to_string_lossy());
    }
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&path)?;
        writeln!(file, "{script}")?;
        drop(file);
        let status = Command::new("/usr/bin/open")
            .args(["-a", "/System/Applications/Utilities/Terminal.app"])
            .arg(&path)
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "Could not open Terminal. {status}"
            )));
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

fn alert(mtm: MainThreadMarker, error: &str) {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str("Remote application unavailable"));
    // A long error in informativeText grows the alert past the screen and hides its buttons.
    let frame = NSRect::new(NSPoint::new(0., 0.), NSSize::new(480., 200.));
    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
    scroll.setHasVerticalScroller(true);
    scroll.setBorderType(NSBorderType::BezelBorder);
    let view = NSTextView::initWithFrame(NSTextView::alloc(mtm), frame);
    view.setString(&NSString::from_str(error));
    view.setEditable(false);
    view.setFont(Some(
        &NSFont::userFixedPitchFontOfSize(11.).unwrap_or_else(|| NSFont::systemFontOfSize(11.)),
    ));
    view.setVerticallyResizable(true);
    view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    scroll.setDocumentView(Some(&view));
    alert.setAccessoryView(Some(&scroll));
    alert.runModal();
}

fn build_menu(
    app: &NSApplication,
    mtm: MainThreadMarker,
    name: &str,
    guest_delegate: Option<&ViewerDelegate>,
) {
    let bar = NSMenu::new(mtm);

    let app_item = NSMenuItem::new(mtm);
    let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(name));
    unsafe {
        app_menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(&format!("Quit {name}")),
            Some(sel!(terminate:)),
            &NSString::from_str("q"),
        );
    }
    app_item.setSubmenu(Some(&app_menu));
    bar.addItem(&app_item);

    let windows_item = NSMenuItem::new(mtm);
    let windows_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Window"));
    unsafe {
        for (title, action, key) in [
            ("Close Window", sel!(performClose:), "w"),
            ("Minimize", sel!(performMiniaturize:), "m"),
        ] {
            windows_menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            );
        }
    }
    if let Some(delegate) = guest_delegate {
        let close = unsafe {
            windows_menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str("Close Remote Window"),
                Some(sel!(closeGuestWindow:)),
                &NSString::from_str(""),
            )
        };
        unsafe { close.setTarget(Some(delegate)) };
    }
    windows_item.setSubmenu(Some(&windows_menu));
    bar.addItem(&windows_item);
    app.setMainMenu(Some(&bar));
    app.setWindowsMenu(Some(&windows_menu));
}
