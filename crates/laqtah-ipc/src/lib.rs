#[cfg(unix)]
#[path = "ipc.rs"]
pub mod ipc;
#[cfg(windows)]
#[path = "ipc_windows.rs"]
pub mod ipc;

#[cfg(unix)]
#[path = "ui_instance.rs"]
pub mod ui_instance;
#[cfg(windows)]
#[path = "ui_instance_windows.rs"]
pub mod ui_instance;
