//! Windows placeholder for the GSR JSON-over-socket client.
//!
//! The Windows engine is in-process and does not expose GSR's `save-replay`/`stop` socket API.
//! The session crate is also platform-stubbed; this type exists only so shared callers compile.

use anyhow::{Result, bail};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// Reply to a single IPC request.
#[derive(Debug, Clone)]
pub struct Reply {
    pub id: u64,
    pub result: String,
    pub data: Option<String>,
}

impl Reply {
    pub fn saved_path(&self) -> Result<&str> {
        if self.result != "ok" {
            bail!("gsr replied with result={:?} data={:?}", self.result, self.data);
        }
        self.data.as_deref().ok_or_else(|| anyhow::anyhow!("gsr replied without a saved path"))
    }
}

/// A connection to one specific GSR instance. GSR has no Windows implementation.
pub struct GsrIpc;

impl GsrIpc {
    pub fn connect(_path: &Path, _timeout: Duration) -> Result<Self> {
        bail!("gpu-screen-recorder IPC is Linux-only; use the in-process Windows engine")
    }

    pub fn request(
        &mut self,
        _name: &str,
        _data: Option<Value>,
        _timeout: Duration,
    ) -> Result<Reply> {
        bail!("gpu-screen-recorder IPC is Linux-only; use the in-process Windows engine")
    }
}
