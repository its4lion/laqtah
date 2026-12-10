//! In-app notifications.
//!
//! They are drawn by the application itself, in the top right corner, the way a capture
//! overlay shows a confirmation. Nothing is handed to a system notification service, so the
//! recording never leaves the machine and no desktop daemon is involved.

use gpui_kit::assets::IconName;
use gpui_kit::component::notification::{Notification, NotificationDelivery, NotificationType};
use gpui_kit::component::Icon;
use gpui_kit::*;

/// How important a notice is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Success,
    Warning,
    Error,
}

impl NoticeKind {
    /// The matching GPUI Kit notification type.
    fn notification_type(self) -> NotificationType {
        match self {
            NoticeKind::Info => NotificationType::Info,
            NoticeKind::Success => NotificationType::Success,
            NoticeKind::Warning => NotificationType::Warning,
            NoticeKind::Error => NotificationType::Error,
        }
    }

    /// The matching icon.
    fn icon(self) -> Icon {
        match self {
            NoticeKind::Info => IconName::Info.into(),
            NoticeKind::Success => IconName::CircleCheck.into(),
            NoticeKind::Warning => IconName::TriangleAlert.into(),
            NoticeKind::Error => IconName::CircleX.into(),
        }
    }

    /// Whether the notice waits for the user instead of disappearing.
    fn persistent(self) -> bool {
        matches!(self, NoticeKind::Error | NoticeKind::Warning)
    }
}

/// Builds the notification the interface shows for an event.
pub fn build(
    kind: NoticeKind,
    title: impl Into<SharedString>,
    body: Option<String>,
    id: u64,
) -> Notification {
    let mut notification = Notification::new()
        .with_type(kind.notification_type())
        .icon(kind.icon())
        .title(title)
        .placement(Anchor::TopRight)
        // The notice is drawn by the application, it is never handed to a system service.
        .delivery(NotificationDelivery::InApp)
        .autohide(!kind.persistent())
        .id1::<Notification>(format!("clip-notice-{id}"));
    if let Some(body) = body {
        notification = notification.message(body);
    }
    notification
}
