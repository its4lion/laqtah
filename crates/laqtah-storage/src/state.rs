//! Internal runtime state, separate from user preferences.

use crate::config::Paths;
use crate::storage;
use anyhow::Result;
use laqtah_contract::CaptureSettings;
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, time::Duration};

const FILE: &str = "state.json";

/// App-managed state that is not user configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeState {
    /// Whether a finished replay session may resume automatically on the next controller start.
    pub resume: bool,
    /// The settings of the active capture, kept so the controller can report/recover it.
    pub capture: Option<CaptureSettings>,
    /// Last update check attempt, in Unix seconds.
    pub last_check_unix: Option<u64>,
    /// Version the person chose to skip.
    pub skipped_version: Option<String>,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self { resume: true, capture: None, last_check_unix: None, skipped_version: None }
    }
}

fn file_path() -> Result<PathBuf> {
    Ok(Paths::state_dir()?.join(FILE))
}

/// Reads runtime state; a missing or damaged file yields defaults.
pub fn load() -> RuntimeState {
    file_path()
        .ok()
        .and_then(|path| storage::read_json::<RuntimeState>(&path).ok())
        .unwrap_or_default()
}

/// Writes runtime state atomically.
pub fn save(state: &RuntimeState) -> Result<()> {
    let path = file_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    storage::write_json(&path, state)
}

/// Applies a change to runtime state under an exclusive lock and writes it back.
pub fn update(change: impl FnOnce(&mut RuntimeState)) -> Result<RuntimeState> {
    let lock = Paths::state_dir()?.join("state.lock");
    storage::with_lock(
        &lock,
        Duration::from_secs(2),
        "Runtime state is busy; try the change again",
        || {
            let mut state = load();
            change(&mut state);
            save(&state)?;
            Ok(state)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_resume_and_have_no_capture_or_update_state() {
        let state = RuntimeState::default();
        assert!(state.resume);
        assert!(state.capture.is_none());
        assert_eq!(state.last_check_unix, None);
        assert_eq!(state.skipped_version, None);
    }
}
