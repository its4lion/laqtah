//! Supervision of the capture engine.
//!
//! Linux supervises a `gpu-screen-recorder` child over its documented IPC socket. Windows uses
//! the in-process WGC/WASAPI engine, so the GSR process/session API is a deliberate stub there.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;
