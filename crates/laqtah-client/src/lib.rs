//! The typed client for the background Laqtah controller.
//!
//! The command line and the Rune interface are both just clients. They talk to the controller
//! over a private unix socket, so recording keeps running when the interface is closed. Keeping
//! this boundary separate means neither client links the capture engine, tray or session code.

#[cfg(unix)]
#[path = "client.rs"]
pub mod client;
#[cfg(windows)]
#[path = "client_windows.rs"]
pub mod client;
pub mod lifecycle;
pub mod local_library;

use anyhow::{Result, bail};
use laqtah_contract::{CONTRACT_VERSION, Command, Reply};
use std::path::PathBuf;

/// The private transport the controller listens on.
pub fn default_socket_path() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        Ok(PathBuf::from(r"\\.\pipe\laqtah-controller"))
    }
    #[cfg(not(windows))]
    {
        Ok(laqtah_storage::config::Paths::runtime_dir()?.join("controller.sock"))
    }
}

/// Parses one command sent from the command line.
pub fn parse_command(s: &str) -> Result<Command> {
    Ok(serde_json::from_str(s)?)
}

/// Parses a reply, rejecting a recorder built against another contract version.
pub fn parse_reply(s: &str) -> Result<Reply> {
    let value: serde_json::Value = serde_json::from_str(s)?;
    if value.get("contract_version").and_then(|v| v.as_u64()) != Some(CONTRACT_VERSION as u64) {
        bail!("Recorder/client versions differ. Quit the old recorder and reopen Laqtah.");
    }
    Ok(serde_json::from_value(value)?)
}
