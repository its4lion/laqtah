#![cfg(unix)]

//! Client for the GSR JSON-over-unix-socket IPC.
//!
//! Protocol reference: `man gpu-screen-recorder`, section IPC. Requests and replies are
//! newline terminated JSON objects. A reply to `save-replay` is only sent after the file has
//! been written, and carries the saved path in `data`.

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// Reply to a single IPC request.
#[derive(Debug, Clone)]
pub struct Reply {
    pub id: u64,
    /// `ok` or `error`.
    pub result: String,
    /// For `save-replay`/`stop` this is the path of the saved file.
    pub data: Option<String>,
}

impl Reply {
    /// Returns the saved path, failing when the reply is an error or carries no path.
    pub fn saved_path(&self) -> Result<&str> {
        if self.result != "ok" {
            bail!("gsr replied with result={:?} data={:?}", self.result, self.data);
        }
        self.data.as_deref().context("gsr replied ok but did not report a saved file path")
    }
}

/// A connection to one specific GSR instance.
pub struct GsrIpc {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    next_id: u64,
}

impl GsrIpc {
    /// Connects to an existing GSR socket, retrying until the socket accepts a connection.
    pub fn connect(path: &std::path::Path, timeout: Duration) -> Result<Self> {
        let deadline = std::time::Instant::now() + timeout;
        let mut last_err = None;
        while std::time::Instant::now() < deadline {
            match UnixStream::connect(path) {
                Ok(stream) => {
                    let reader = BufReader::new(
                        stream.try_clone().context("failed to clone the ipc socket for reading")?,
                    );
                    return Ok(Self { writer: stream, reader, next_id: 1 });
                }
                Err(err) => {
                    last_err = Some(err);
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        bail!(
            "timed out connecting to the gsr ipc socket at {}: {}",
            path.display(),
            last_err
                .map(|err| err.to_string())
                .unwrap_or_else(|| "no connection attempt was made".to_string())
        )
    }

    /// Sends a request and waits for the reply with the matching id.
    ///
    /// `timeout` applies to the whole exchange, so a slow `save-replay` needs a generous value.
    pub fn request(&mut self, name: &str, data: Option<Value>, timeout: Duration) -> Result<Reply> {
        let id = self.next_id;
        self.next_id += 1;

        let mut request = Map::new();
        request.insert("id".to_string(), json!(id));
        request.insert("name".to_string(), json!(name));
        if let Some(data) = data {
            request.insert("data".to_string(), data);
        }

        let mut line =
            serde_json::to_string(&Value::Object(request)).context("failed to encode request")?;
        line.push('\n');
        self.writer.write_all(line.as_bytes()).context("failed to write the ipc request")?;
        self.writer.flush().context("failed to flush the ipc request")?;

        self.writer
            .set_read_timeout(Some(timeout))
            .context("failed to set the ipc read timeout")?;
        self.writer
            .set_write_timeout(Some(Duration::from_secs(10)))
            .context("failed to set the ipc write timeout")?;

        loop {
            let mut buffer = String::new();
            let read = match self.reader.read_line(&mut buffer) {
                Ok(read) => read,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    bail!("the {name} request timed out after {timeout:?}")
                }
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("failed to read the ipc reply for {name}"))?;
                }
            };
            if read == 0 {
                bail!("the gsr ipc socket closed while waiting for the {name} reply");
            }

            let value: Value = serde_json::from_str(buffer.trim())
                .with_context(|| format!("the gsr ipc reply is not valid json: {buffer:?}"))?;

            let reply_id = value.get("id").and_then(Value::as_u64).unwrap_or(0);
            if reply_id != id {
                // Stale or unsolicited message, keep reading until our reply shows up.
                continue;
            }

            let result = value.get("result").and_then(Value::as_str).unwrap_or("error").to_string();
            let data = value.get("data").and_then(Value::as_str).map(ToString::to_string);

            return Ok(Reply { id: reply_id, result, data });
        }
    }
}
