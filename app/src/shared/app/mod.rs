//! The short pieces of the GTK window's `app` module the GPUI shell also
//! reads: notices, sending, the Dock badge, notifications and the tray feed.

pub mod announce;
pub mod dock_badge;
pub mod notifications;
pub mod sending;
#[cfg(target_os = "linux")]
pub mod tray_feed;
