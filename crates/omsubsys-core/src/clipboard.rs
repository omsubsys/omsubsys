//! Plain-text clipboard focus state kept free of any UI toolkit.
#[derive(Default)]
pub struct ClipboardSync {
    /// Newest X11 copy not yet written to the local pasteboard.
    remote: Option<String>,
    /// Pasteboard change count last offered to or written from the remote.
    seen: Option<isize>,
}

impl ClipboardSync {
    /// On becoming key. True when the local pasteboard changed since last seen;
    /// that copy is newer than any X11 copy received before focus.
    pub fn focus(&mut self, change_count: isize) -> bool {
        let changed = self.seen.replace(change_count) != Some(change_count);
        if changed {
            self.remote = None;
        }
        changed
    }

    /// Whether [`focus`](Self::focus) would observe a local change at
    /// `change_count` without marking it as seen yet. Hosts that read the
    /// clipboard through a fallible API use this to retry a busy clipboard
    /// later instead of losing the offer.
    pub fn changed_since(&self, change_count: isize) -> bool {
        self.seen != Some(change_count)
    }

    /// On resigning key. Text to write, unless the pasteboard already holds it.
    pub fn take_remote(&mut self, current: Option<&str>) -> Option<String> {
        self.remote
            .take()
            .filter(|text| current != Some(text.as_str()))
    }

    /// Record text copied by an X11 client.
    pub fn receive(&mut self, text: String) {
        self.remote = Some(text);
    }

    /// Record that the local pasteboard changed outside this sync (for
    /// example a clipboard-update notification). Any remote text received
    /// earlier is stale and must not overwrite the newer local copy.
    pub fn local_changed(&mut self) {
        self.remote = None;
    }

    /// Record the pasteboard change count after writing remote text.
    pub fn written(&mut self, change_count: isize) {
        self.seen = Some(change_count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasteboard_sync_skips_echoes_and_stale_remote_copies() {
        let mut sync = ClipboardSync::default();
        assert!(sync.focus(1));
        assert!(!sync.focus(1));

        sync.remote = Some("linux".into());
        assert_eq!(sync.take_remote(Some("mac")), Some("linux".into()));
        assert_eq!(sync.take_remote(Some("mac")), None);
        sync.remote = Some("same".into());
        assert_eq!(sync.take_remote(Some("same")), None);

        // A local copy made while unfocused beats an older X11 copy.
        sync.remote = Some("stale".into());
        assert!(sync.focus(2));
        assert_eq!(sync.take_remote(Some("mac")), None);

        // A clipboard-update notification also discards stale remote text
        // without marking a new local sequence as seen.
        sync.receive("stale".into());
        sync.local_changed();
        assert_eq!(sync.take_remote(Some("mac")), None);

        // A reader that cannot read the clipboard yet can check for a change
        // without marking it seen, then retry the same focus transition.
        let mut sync = ClipboardSync::default();
        assert!(sync.changed_since(1));
        assert!(sync.focus(1));
        assert!(!sync.changed_since(1));
        assert!(sync.changed_since(2));
        assert!(!sync.changed_since(1));
    }
}
