//! One short exchange with the background controller.
//!
//! The controller answers one command per connection and then closes it, so a client never
//! holds capture state open. Commands are deliberately small JSON lines.

use crate::{default_socket_path, parse_reply};
use anyhow::{Context, Result, bail};
use laqtah_contract::{Command, Event, MAX_IPC_LINE_BYTES, Reply};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

/// A connection to the controller.
pub struct ControllerClient {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    events: Vec<Event>,
}

impl ControllerClient {
    /// Connects to a running controller.
    pub fn connect(socket_path: &Path) -> Result<Self> {
        Self::connect_with_timeout(socket_path, std::time::Duration::from_secs(300))
    }

    pub fn connect_with_timeout(socket_path: &Path, timeout: std::time::Duration) -> Result<Self> {
        let stream = UnixStream::connect(socket_path).with_context(|| {
            format!("could not reach the Laqtah controller at {}", socket_path.display())
        })?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(std::time::Duration::from_secs(10)))?;
        let reader =
            BufReader::new(stream.try_clone().context("failed to clone the controller socket")?);
        Ok(Self { writer: stream, reader, events: Vec::new() })
    }

    /// The events that arrived since the last call.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// Sends a command and waits for its reply.
    pub fn send(&mut self, command: &Command) -> Result<Reply> {
        let mut message = serde_json::to_value(command)?;
        message["contract_version"] = serde_json::json!(laqtah_contract::CONTRACT_VERSION);
        let payload = serde_json::to_string(&message)?;
        self.writer.write_all(payload.as_bytes())?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()?;

        loop {
            let mut line = String::new();
            use std::io::Read;
            let read =
                self.reader.by_ref().take((MAX_IPC_LINE_BYTES + 1) as u64).read_line(&mut line)?;
            if line.len() > MAX_IPC_LINE_BYTES || !line.ends_with('\n') {
                bail!("Controller reply is too large or incomplete");
            }
            if read == 0 {
                bail!("the controller closed the connection");
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let value: serde_json::Value = serde_json::from_str(trimmed)?;
            if value.get("reply").is_some() {
                return parse_reply(trimmed);
            }
            // Anything else is an event, it is kept for the caller.
            if let Ok(event) = serde_json::from_value::<Event>(value) {
                self.events.push(event);
            }
        }
    }
}

/// Sends a command to the controller and waits for the reply.
///
/// The interface uses this instead of holding a connection open; every command is a short
/// exchange over the private socket.
pub async fn send_to_controller(command: &Command) -> Result<Reply> {
    let socket = default_socket_path()?;
    let mut client = ControllerClient::connect(&socket)?;
    client.send(command)
}
