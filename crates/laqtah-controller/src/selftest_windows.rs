//! Windows feasibility-run compatibility surface.
//!
//! The Linux F0.1 self-test drives GSR over its IPC socket. The Windows WGC/WASAPI/FFmpeg path
//! has its own validation gate (plan/windows.md) and is not exercised by this CLI command yet.

use anyhow::{Result, bail};
use laqtah_storage::config::CaptureConfig;
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct SelfTestOptions {
    pub config: CaptureConfig,
    pub early_save_after: Duration,
    pub warmup: Duration,
    pub save_seconds: Option<u64>,
    pub repeat_saves: u32,
    pub marker_command: Option<String>,
    pub marker_source: Option<String>,
    pub marker_frequency_hz: f64,
    pub report_path: Option<PathBuf>,
    pub ffprobe_bin: String,
    pub ffmpeg_bin: String,
}

#[derive(Debug, Clone)]
pub struct Check {
    pub id: String,
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

impl Check {
    #[allow(dead_code)]
    fn new(id: &str, name: &str, passed: bool, detail: impl Into<String>) -> Self {
        Self { id: id.to_string(), name: name.to_string(), passed, detail: detail.into() }
    }
}

#[derive(Debug)]
pub struct SelfTestReport {
    pub checks: Vec<Check>,
    pub saves: Vec<Value>,
    pub report_path: Option<PathBuf>,
}

impl SelfTestReport {
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|check| check.passed)
    }

    pub fn print_summary(&self) {
        for check in &self.checks {
            println!(
                "[{}] {} - {}",
                if check.passed { "PASS" } else { "FAIL" },
                check.name,
                check.detail
            );
        }
        println!(
            "\n{} checks, {} failed",
            self.checks.len(),
            self.checks.iter().filter(|check| !check.passed).count()
        );
        if let Some(path) = &self.report_path {
            println!("report: {}", path.display());
        }
    }
}

/// The Windows gate is documented in `plan/windows.md`; do not pretend this Linux self-test
/// covers WGC/WASAPI.
pub fn run(_options: &SelfTestOptions) -> Result<SelfTestReport> {
    bail!(
        "The capture feasibility self-test is Linux/GSR-only. Windows validation uses the WGC/WASAPI/FFmpeg checklist in plan/windows.md."
    )
}
