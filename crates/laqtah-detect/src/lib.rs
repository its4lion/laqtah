//! Game detection: the active window's class/title becomes a best-effort game name.
//!
//! Linux reads KWin's activation reports over D-Bus. Windows polls `GetForegroundWindow` and
//! its process/class/title. Both are metadata only: a miss never blocks recording or saving.

#[cfg(unix)]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use linux::*;
#[cfg(windows)]
pub use windows::*;
