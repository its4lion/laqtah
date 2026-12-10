//! The notices the interface shows in the corner of the window.
//!
//! A notice is queued when the event happens and pushed into the list with the next frame,
//! because the list needs a window and an event handler is the only place that has one.

use super::{notifications::NoticeKind, App};

/// A notice that is waiting for the next frame.
pub struct Pending {
    pub kind: NoticeKind,
    pub title: String,
    pub body: Option<String>,
}

impl App {
    /// Shows a notice in the corner of the window.
    pub(super) fn notify(
        &mut self,
        kind: NoticeKind,
        title: impl Into<String>,
        body: Option<String>,
    ) {
        self.pending_notices.push(Pending { kind, title: title.into(), body });
    }

    /// Reports a finished save the way a capture overlay does.
    pub(super) fn notify_saved(&mut self, seconds: f64, path: &str) {
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        self.notify(NoticeKind::Success, format!("Replay saved · {seconds:.1}s"), Some(name));
    }

    /// Reports a failure.
    pub(super) fn notify_failed(&mut self, title: &str, error: &str) {
        self.notify(NoticeKind::Error, title.to_string(), Some(error.to_string()));
    }
}
