/// Platform-independent meter DSP shared by the Linux and Windows pollers.
mod mic_meter_level;

#[cfg(unix)]
#[path = "audio_volume.rs"]
pub mod audio_volume;
#[cfg(windows)]
#[path = "audio_volume_windows.rs"]
pub mod audio_volume;
#[cfg(unix)]
#[path = "mic_meter.rs"]
pub mod mic_meter;
#[cfg(windows)]
#[path = "mic_meter_windows.rs"]
pub mod mic_meter;

pub mod controller;
#[cfg(unix)]
pub mod desktop;
#[cfg(windows)]
#[path = "desktop_windows.rs"]
pub mod desktop;
pub mod diagnostics;
#[cfg(unix)]
#[path = "selftest.rs"]
pub mod selftest;
#[cfg(windows)]
#[path = "selftest_windows.rs"]
pub mod selftest;
mod sound;
mod system;

/// Runs the background controller in this process.
pub fn run_controller(library_root: std::path::PathBuf) -> anyhow::Result<()> {
    let socket = crate::controller::default_socket_path()?;
    println!("laqtah controller");
    println!("  library: {}", library_root.display());
    println!("  socket:  {}", socket.display());

    let controller = std::sync::Arc::new(crate::controller::Controller::new(library_root)?);
    controller.run(&socket)
}
