use crate::{
    config::Host,
    dock_apps::icon_image,
    remote::{self, App, Catalogue, Task},
};
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{
    MainThreadMarker, NSIndexSet, NSObject, NSObjectProtocol, NSPoint, NSRange, NSRect, NSSize,
    NSString,
};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

pub(crate) fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}
const WIDTH: f64 = 376.;
const HEIGHT: f64 = 556.;
const INSET: f64 = 24.;
const LIST_WIDTH: f64 = WIDTH - 2. * INSET;
const ROW_HEIGHT: f64 = 40.;

pub(crate) const PANEL: u32 = 0x1d1f29;
const BORDER: u32 = 0x3a3f5b;
pub(crate) const SELECTION: u32 = 0x272936;
pub(crate) const TEXT: u32 = 0xb5bfe2;
pub(crate) const MUTED: u32 = 0x969fc2;
pub(crate) const GREEN: u32 = 0x9dbb61;

pub(crate) fn color(rgb: u32) -> Retained<NSColor> {
    let channel = |shift: u32| ((rgb >> shift) & 255) as f64 / 255.;
    NSColor::colorWithSRGBRed_green_blue_alpha(channel(16), channel(8), channel(0), 1.)
}

pub(crate) fn mono(size: f64) -> Retained<NSFont> {
    NSFont::fontWithName_size(&NSString::from_str("Iosevka"), size)
        .unwrap_or_else(|| NSFont::monospacedSystemFontOfSize_weight(size, 0.))
}

define_class!(
    #[unsafe(super = NSWindow)]
    #[thread_kind = MainThreadOnly]
    struct LaunchpadWindow;
    impl LaunchpadWindow {
        // Borderless windows need to opt in to keyboard input.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool { true }

        #[unsafe(method(cancelOperation:))]
        fn dismiss(&self, _: Option<&AnyObject>) { self.orderOut(None); }
    }
);

define_class!(
    #[unsafe(super = NSTableRowView)]
    #[thread_kind = MainThreadOnly]
    struct AppRow;
    impl AppRow {
        #[unsafe(method(drawSelectionInRect:))]
        fn draw_selection(&self, dirty: NSRect) {
            color(SELECTION).setFill();
            NSRectFill(dirty);
        }

        #[unsafe(method(setSelected:))]
        fn select(&self, selected: bool) {
            unsafe { let _: () = msg_send![super(self), setSelected: selected]; }
            tint_cell(self);
        }
    }
);

fn tint_cell(row: &NSTableRowView) {
    if row.numberOfColumns() > 0
        && let Some(cell) = row
            .viewAtColumn(0)
            .and_then(|v| v.downcast::<NSTableCellView>().ok())
    {
        let selected = row.isSelected();
        // app_row installs both outlets as retained subviews.
        if let Some(label) = unsafe { cell.textField() } {
            label.setTextColor(Some(&color(if selected { GREEN } else { TEXT })));
        }
        if let Some(icon) = unsafe { cell.imageView() }
            && icon.image().is_some_and(|image| image.isTemplate())
        {
            icon.setContentTintColor(Some(&color(if selected { GREEN } else { MUTED })));
        }
    }
}

define_class!(
    #[unsafe(super=NSObject)]
    #[thread_kind=MainThreadOnly]
    #[ivars=RefCell<Vec<App>>]
    struct Rows;
    unsafe impl NSObjectProtocol for Rows {}
    unsafe impl NSTableViewDataSource for Rows {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn count(&self,_:&NSTableView)->isize {self.ivars().borrow().len() as isize}
    }
    unsafe impl NSControlTextEditingDelegate for Rows {}
    unsafe impl NSTableViewDelegate for Rows {
        #[unsafe(method_id(tableView:rowViewForRow:))]
        fn row_view(&self, _: &NSTableView, _: isize) -> Option<Retained<NSTableRowView>> {
            let view: Retained<AppRow> = unsafe { msg_send![AppRow::alloc(self.mtm()), initWithFrame: NSRect::ZERO] };
            Some(view.into_super())
        }
        #[unsafe(method(tableView:didAddRowView:forRow:))]
        fn added_row(&self, _: &NSTableView, row: &NSTableRowView, _: isize) {
            tint_cell(row);
        }
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn cell(&self, _: &NSTableView, _: Option<&NSTableColumn>, row: isize) -> Option<Retained<NSView>> {
            let apps = self.ivars().borrow();
            apps.get(row as usize).map(|app| app_row(self.mtm(), app))
        }
    }
);
fn app_row(mtm: MainThreadMarker, app: &App) -> Retained<NSView> {
    let cell = NSTableCellView::initWithFrame(
        NSTableCellView::alloc(mtm),
        rect(0., 0., LIST_WIDTH, ROW_HEIGHT),
    );
    let icon = NSImageView::initWithFrame(NSImageView::alloc(mtm), rect(12., 12., 16., 16.));
    let image = app.icon.as_deref().and_then(icon_image).or_else(|| {
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("square.on.square"),
            None,
        )
    });
    icon.setImageScaling(NSImageScaling::ScaleProportionallyDown);
    icon.setImage(image.as_deref());
    let name = NSTextField::labelWithString(&NSString::from_str(&app.name), mtm);
    name.setFont(Some(&NSFont::systemFontOfSize(14.)));
    name.setUsesSingleLineMode(true);
    name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    name.setFrame(rect(38., 10., LIST_WIDTH - 48., 19.));
    name.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    cell.addSubview(&icon);
    cell.addSubview(&name);
    // Both weak outlets are retained by the cell's subview hierarchy.
    unsafe {
        cell.setImageView(Some(&icon));
        cell.setTextField(Some(&name));
    }
    cell.setToolTip(Some(&NSString::from_str(&format!(
        "{}\n{}",
        app.name, app.id
    ))));
    cell.into_super()
}

pub(crate) fn button(
    mtm: MainThreadMarker,
    title: &str,
    target: &AnyObject,
    action: Sel,
    frame: NSRect,
) -> Retained<NSButton> {
    let button = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(title),
            Some(target),
            Some(action),
            mtm,
        )
    };
    button.setBordered(false);
    button.setFont(Some(&mono(12.)));
    button.setContentTintColor(Some(&color(MUTED)));
    button.setFrame(frame);
    button
}

pub(crate) fn panel(mtm: MainThreadMarker, frame: NSRect, title: &str) -> Retained<NSWindow> {
    let window: Retained<LaunchpadWindow> = unsafe {
        msg_send![LaunchpadWindow::alloc(mtm), initWithContentRect: frame,
            styleMask: NSWindowStyleMask::Borderless, backing: NSBackingStoreType::Buffered, defer: false]
    };
    let window = window.into_super();
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str(title));
    window.setAppearance(
        NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref(),
    );
    window.setBackgroundColor(Some(&color(PANEL)));
    window.setHasShadow(true);
    window.setMovableByWindowBackground(true);
    window.center();
    let border = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
    border.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    border.setBoxType(NSBoxType::Custom);
    border.setTitlePosition(NSTitlePosition::NoTitle);
    border.setCornerRadius(0.);
    border.setBorderWidth(2.);
    border.setBorderColor(&color(BORDER));
    border.setFillColor(&color(PANEL));
    window.contentView().unwrap().addSubview(&border);
    window
}

pub struct Launcher {
    pub window: Retained<NSWindow>,
    pub host: Option<Host>,
    open: Retained<NSButton>,
    install: Retained<NSButton>,
    host_label: Retained<NSTextField>,
    pub(crate) search: Retained<NSTextField>,
    table: Retained<NSTableView>,
    rows: Retained<Rows>,
    status: Retained<NSTextField>,
    task: Option<Catalogue>,
    icons: Option<(Instant, Task<remote::Icons>)>,
    apps: Vec<App>,
    query: String,
}
impl Launcher {
    pub fn new(mtm: MainThreadMarker, target: &AnyObject) -> Self {
        let frame = rect(0., 0., WIDTH, HEIGHT);
        let window = panel(mtm, frame, "omsubsys");
        let v = window.contentView().unwrap();

        let title = NSTextField::labelWithString(&NSString::from_str("Apps"), mtm);
        title.setFont(Some(&NSFont::boldSystemFontOfSize(26.)));
        title.setTextColor(Some(&NSColor::labelColor()));
        title.setFrame(rect(INSET, HEIGHT - 56., LIST_WIDTH - 38., 34.));
        v.addSubview(&title);
        let search = NSTextField::initWithFrame(
            NSTextField::alloc(mtm),
            rect(INSET, HEIGHT - 128., LIST_WIDTH, 30.),
        );
        search.setBezeled(true);
        search.setFont(Some(&NSFont::systemFontOfSize(14.)));
        search.setPlaceholderString(Some(&NSString::from_str("Search apps")));
        search.setAccessibilityLabel(Some(&NSString::from_str("Search apps")));
        search.setToolTip(Some(&NSString::from_str(
            "Search by app name or desktop ID",
        )));
        let host_label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        host_label.setFont(Some(&mono(12.)));
        host_label.setTextColor(Some(&color(MUTED)));
        host_label.setUsesSingleLineMode(true);
        host_label.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        host_label.setFrame(rect(INSET, HEIGHT - 80., LIST_WIDTH - 106., 19.));
        v.addSubview(&host_label);
        let machines = button(
            mtm,
            "Machines…",
            target,
            sel!(manageMachines:),
            rect(WIDTH - INSET - 96., HEIGHT - 83., 96., 26.),
        );
        v.addSubview(&machines);
        let rows: Retained<Rows> =
            unsafe { msg_send![super(Rows::alloc(mtm).set_ivars(RefCell::default())), init] };
        let table =
            NSTableView::initWithFrame(NSTableView::alloc(mtm), rect(0., 0., LIST_WIDTH, 420.));
        let column = NSTableColumn::initWithIdentifier(
            NSTableColumn::alloc(mtm),
            &NSString::from_str("app"),
        );
        column.setWidth(LIST_WIDTH);
        column.setEditable(false);
        table.addTableColumn(&column);
        table.setStyle(NSTableViewStyle::Plain);
        table.setUsesAutomaticRowHeights(false);
        table.setBackgroundColor(&color(PANEL));
        table.setIntercellSpacing(NSSize::new(0., 2.));
        table.setHeaderView(None);
        table.setRowHeight(ROW_HEIGHT);
        table.setAccessibilityLabel(Some(&NSString::from_str("Apps")));
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(&*rows)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*rows)));
            table.setTarget(Some(target));
            table.setDoubleAction(Some(sel!(chooseApp:)));
        }
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            rect(INSET, 98., LIST_WIDTH, HEIGHT - 236.),
        );
        scroll.setBackgroundColor(&color(PANEL));
        scroll.setDrawsBackground(true);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setDocumentView(Some(&table));
        let status = NSTextField::wrappingLabelWithString(
            &NSString::from_str("Reading installed applications over SSH…"),
            mtm,
        );
        status.setFont(Some(&NSFont::systemFontOfSize(12.)));
        status.setTextColor(Some(&color(MUTED)));
        status.setFrame(rect(INSET, 54., LIST_WIDTH, 34.));
        let open = button(
            mtm,
            "Open App",
            target,
            sel!(chooseApp:),
            rect(WIDTH - INSET - 100., 18., 100., 30.),
        );
        open.setBordered(true);
        open.setFont(Some(&NSFont::systemFontOfSize(13.)));
        open.setContentTintColor(None);
        open.setKeyEquivalent(&NSString::from_str("\r"));
        let install = button(
            mtm,
            "Install apps…",
            target,
            sel!(installApps:),
            rect(148., 18., 96., 30.),
        );
        install.setToolTip(Some(&NSString::from_str("Install apps in the Omarchy VM")));
        install.setHidden(true);
        install.setEnabled(false);
        let refresh = button(
            mtm,
            "Refresh",
            target,
            sel!(refresh:),
            rect(INSET, 18., 60., 30.),
        );
        refresh.setToolTip(Some(&NSString::from_str("Refresh apps")));
        let lock = button(
            mtm,
            "Lock",
            target,
            sel!(lockOmarchy:),
            rect(92., 18., 48., 30.),
        );
        lock.setToolTip(Some(&NSString::from_str("Lock Omarchy")));
        for secondary in [&machines, &install, &refresh, &lock] {
            secondary.setFont(Some(&NSFont::systemFontOfSize(12.)));
        }
        let close = button(
            mtm,
            "×",
            &window,
            sel!(orderOut:),
            rect(WIDTH - INSET - 28., HEIGHT - 52., 28., 28.),
        );
        close.setFont(Some(&mono(16.)));
        close.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        close.setToolTip(Some(&NSString::from_str("Close launcher")));
        close.setAccessibilityLabel(Some(&NSString::from_str("Close launcher")));
        v.addSubview(&close);
        open.setEnabled(false);
        v.addSubview(&search);
        v.addSubview(&scroll);
        v.addSubview(&status);
        v.addSubview(&refresh);
        v.addSubview(&lock);
        v.addSubview(&install);
        v.addSubview(&open);
        window.makeFirstResponder(Some(&search));
        Self {
            window,
            host: None,
            host_label,
            open,
            install,
            search,
            table,
            rows,
            status,
            task: None,
            icons: None,
            apps: Vec::new(),
            query: String::new(),
        }
    }
    pub fn clear_apps(&mut self, message: &str) {
        self.task = None;
        self.icons = None;
        self.apps.clear();
        self.filter();
        self.set_status(message);
    }
    pub fn configure(&mut self, host: Result<Host, String>, name: Option<&str>) {
        if self.host.as_ref().map(Host::name) != host.as_ref().ok().map(Host::name) {
            self.search.setStringValue(&NSString::from_str(""));
        }
        self.host = None;
        self.clear_apps("Checking connection…");
        self.install
            .setHidden(!matches!(&host, Ok(Host::LocalVm { .. })));
        self.set_install_available(false);
        let name = NSString::from_str(name.unwrap_or_else(|| host.as_ref().map_or("", Host::name)));
        self.host_label.setStringValue(&name);
        self.host_label.setToolTip(Some(&name));
        match host {
            Ok(host) => self.host = Some(host),
            Err(e) => {
                self.window.orderOut(None);
                self.error(&e);
            }
        }
    }
    pub fn machine_name(&self) -> String {
        self.host_label.stringValue().to_string()
    }
    pub fn set_install_available(&self, online: bool) {
        self.install.setEnabled(online && !self.install.isHidden());
    }
    pub fn load_apps(&mut self) {
        let Some(host) = &self.host else {
            return;
        };
        match Catalogue::start(host) {
            Ok(task) => {
                self.task = Some(task);
                self.set_status("Reading installed apps…");
            }
            Err(e) => self.error(&e),
        }
    }
    pub fn present(&self) {
        self.window.makeKeyAndOrderFront(None);
        self.window.makeFirstResponder(Some(&self.search));
        #[allow(deprecated)]
        NSApplication::sharedApplication(self.window.mtm()).activateIgnoringOtherApps(true);
    }
    pub fn move_selection(&mut self, delta: isize) {
        self.tick();
        let count = self.table.numberOfRows();
        if count > 0 {
            let row = (self.table.selectedRow() + delta).clamp(0, count - 1);
            self.table.selectRowIndexes_byExtendingSelection(
                &NSIndexSet::indexSetWithIndex(row as usize),
                false,
            );
            self.table.scrollRowToVisible(row);
        }
    }
    pub fn waiting_for_vm_catalogue(&self) -> bool {
        matches!(self.host, Some(Host::LocalVm { .. })) && self.task.is_some()
    }

    pub fn set_apps(&mut self, apps: Vec<App>) {
        self.apps = apps;
        self.icons = self
            .host
            .as_ref()
            .filter(|_| !self.apps.is_empty())
            .and_then(|host| remote::icons(host, &self.apps).ok())
            .map(|task| (Instant::now() + Duration::from_secs(3), task));
        self.filter();
    }

    pub fn tick(&mut self) {
        if let Some(result) = self.task.as_mut().and_then(Catalogue::poll) {
            self.task = None;
            match result {
                Ok(apps) => self.set_apps(apps),
                Err(e) => self.error(&e),
            }
        }
        if let Some((deadline, task)) = &self.icons {
            let result = task.poll();
            if result.is_some() || Instant::now() >= *deadline {
                self.icons = None;
                if let Some(Ok(icons)) = result
                    && !icons.is_empty()
                {
                    self.update_icons(&icons);
                }
            }
        }
        if !self.apps.is_empty() && self.query != self.search.stringValue().to_string() {
            self.filter();
        }
    }

    fn update_icons(&mut self, icons: &remote::Icons) {
        for app in self
            .apps
            .iter_mut()
            .chain(self.rows.ivars().borrow_mut().iter_mut())
        {
            app.icon = icons.get(&app.id).cloned();
        }
        self.table.reloadDataForRowIndexes_columnIndexes(
            &NSIndexSet::indexSetWithIndexesInRange(NSRange::new(
                0,
                self.table.numberOfRows() as usize,
            )),
            &NSIndexSet::indexSetWithIndex(0),
        );
    }
    fn filter(&mut self) {
        self.query = self.search.stringValue().to_string();
        let (matches, message) = matching_apps(&self.apps, &self.query);
        let count = matches.len();
        *self.rows.ivars().borrow_mut() = matches;
        self.table.reloadData();
        if count > 0 {
            self.table
                .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(0), false);
        }
        self.open.setEnabled(count > 0);
        self.set_status(&message);
    }
    pub fn selection(&mut self) -> Option<App> {
        self.tick();
        self.rows
            .ivars()
            .borrow()
            .get(self.table.selectedRow() as usize)
            .cloned()
    }
    pub fn error(&self, message: &str) {
        eprintln!("omsubsys: {message}");
        self.set_status(message);
    }

    pub fn set_status(&self, e: &str) {
        self.status.setStringValue(&NSString::from_str(e));
        self.status.setToolTip(Some(&NSString::from_str(e)))
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        self.window.orderOut(None);
    }
}

fn matching_apps(apps: &[App], query: &str) -> (Vec<App>, String) {
    let needle = query.trim().to_lowercase();
    let matches: Vec<_> = apps
        .iter()
        .filter(|app| {
            app.name.to_lowercase().contains(&needle) || app.id.to_lowercase().contains(&needle)
        })
        .cloned()
        .collect();

    let message = match (matches.len(), needle.is_empty()) {
        (0, true) => "No desktop apps found on this host.".into(),
        (0, false) => "No matching apps. Try another search.".into(),
        (1, _) => "1 application".into(),
        (count, _) => format!("{count} applications"),
    };
    (matches, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str) -> App {
        App {
            id: id.into(),
            name: name.into(),
            icon: None,
        }
    }

    #[test]
    fn search_matches_names_and_ids_in_catalogue_order() {
        let apps = [
            app("z.desktop", "Text Editor"),
            app("browser.desktop", "Browser"),
            app("org.Edit.desktop", "Notes"),
        ];
        let (matches, message) = matching_apps(&apps, "  eDiT  ");
        assert_eq!(matches, [apps[0].clone(), apps[2].clone()]);
        assert_eq!(message, "2 applications");
        assert_eq!(matching_apps(&apps, "NOTES").1, "1 application");
    }

    #[test]
    fn search_distinguishes_an_empty_catalogue_from_a_miss() {
        let apps = [app("a", "Alpha"), app("b", "Beta")];
        assert_eq!(matching_apps(&apps, " \t ").0, apps);
        assert_eq!(
            matching_apps(&[], " ").1,
            "No desktop apps found on this host."
        );
        assert_eq!(
            matching_apps(&apps, "xyz").1,
            "No matching apps. Try another search."
        );
    }
}
