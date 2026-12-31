//! Windows named-pipe client for the background controller.
//!
//! The protocol is the same JSON line protocol as Linux; only the transport differs. The
//! controller's Windows single-instance backend owns the server pipe.

use crate::{default_socket_path, parse_reply};
use anyhow::{Context, Result, bail};
use laqtah_contract::{Command, Event, MAX_IPC_LINE_BYTES, Reply};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// A connection to the controller.
pub struct ControllerClient {
    writer: std::fs::File,
    reader: BufReader<std::fs::File>,
    events: Vec<Event>,
}

impl ControllerClient {
    pub fn connect(socket_path: &Path) -> Result<Self> {
        Self::connect_with_timeout(socket_path, Duration::from_secs(300))
    }

    pub fn connect_with_timeout(socket_path: &Path, timeout: Duration) -> Result<Self> {
        let deadline = Instant::now() + timeout;
        loop {
            match OpenOptions::new().read(true).write(true).open(socket_path) {
                Ok(pipe) => {
                    let reader = BufReader::new(
                        pipe.try_clone().context("failed to clone the controller pipe")?,
                    );
                    return Ok(Self { writer: pipe, reader, events: Vec::new() });
                }
                Err(error) => {
                    if Instant::now() >= deadline {
                        return Err(error).with_context(|| {
                            format!(
                                "could not reach the Laqtah controller at {}",
                                socket_path.display()
                            )
                        });
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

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
            if let Ok(event) = serde_json::from_value::<Event>(value) {
                self.events.push(event);
            }
        }
    }
}

pub async fn send_to_controller(command: &Command) -> Result<Reply> {
    let socket = default_socket_path()?;
    let mut client = ControllerClient::connect(&socket)?;
    client.send(command)
}
