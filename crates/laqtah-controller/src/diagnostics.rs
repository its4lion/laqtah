//! Read-only, allowlisted diagnostics. No capture, permission prompts, logs, tokens or media.
use crate::controller;
use anyhow::{Context, Result};
use laqtah_client::client::ControllerClient;
use laqtah_contract::{CONTRACT_VERSION, Command, Reply};
use serde::Serialize;
use std::{io::Write, path::Path, process::Command as Process, time::Duration};

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum CheckState {
    Pass,
    Warning,
    Failed,
}

#[derive(Serialize)]
struct Check {
    name: &'static str,
    state: CheckState,
    detail: String,
}

/// A privacy-preserving snapshot built from an explicit field allowlist.
#[derive(Serialize)]
pub struct DiagnosticReport {
    app_version: &'static str,
    contract_version: u32,
    os: &'static str,
    architecture: &'static str,
    graphical_session: &'static str,
    checks: Vec<Check>,
}

impl DiagnosticReport {
    pub fn is_healthy(&self) -> bool {
        !self.checks.iter().any(|check| matches!(check.state, CheckState::Failed))
    }

    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Refuses to overwrite any existing report or follow a destination symlink.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path).context("Choose a new diagnostic report filename")?;
        file.write_all(self.to_json()?.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }
}

/// Inspects dependencies and existing integration state without starting a recorder.
pub fn collect() -> DiagnosticReport {
    let mut checks = Vec::new();
    #[cfg(unix)]
    let tools = [
        ("gpu-screen-recorder", "gpu-screen-recorder".to_string(), "--version"),
        ("ffmpeg", laqtah_media::tools::ffmpeg(), "-version"),
        ("ffprobe", laqtah_media::tools::ffprobe(), "-version"),
    ];
    #[cfg(windows)]
    let tools = [
        ("ffmpeg", laqtah_media::tools::ffmpeg(), "-version"),
        ("ffprobe", laqtah_media::tools::ffprobe(), "-version"),
    ];
    for (name, bin, flag) in tools {
        let check = match Process::new(&bin).arg(flag).output() {
            Ok(output) if output.status.success() => Check {
                name,
                state: CheckState::Pass,
                detail: String::from_utf8_lossy(&output.stdout).lines().next().unwrap_or("Available").chars().take(160).collect(),
            },
            _ => Check { name, state: CheckState::Failed, detail: "Missing or not executable. Install the dependency using your distribution's supported package source; Laqtah does not install system packages.".into() },
        };
        checks.push(check);
    }
    let discovered = laqtah_capabilities::capabilities();
    match discovered {
        Ok(caps) => {
            checks.push(Check { name: "capture_targets", state: if caps.capture_targets.is_empty() { CheckState::Warning } else { CheckState::Pass }, detail: format!("{} targets discovered; no capture or permission request was started", caps.capture_targets.len()) });
            checks.push(Check { name: "audio_sources", state: CheckState::Pass, detail: format!("{} device/application entries; no source names are included", caps.audio_sources.len()) });
            checks.push(Check { name: "application_audio", state: if caps.audio_source_warning.is_some() { CheckState::Warning } else { CheckState::Pass }, detail: caps.audio_source_warning.unwrap_or_else(|| "Application discovery available; only applications with audio streams are listed".into()) });
        }
        Err(_) => checks.push(Check { name: "capture_discovery", state: CheckState::Warning, detail: "Discovery unavailable. Check GSR, the graphical session and the audio server; no permissions were changed.".into() }),
    }
    #[cfg(unix)]
    {
        let portal = portal_available();
        checks.push(Check { name: "shortcut_portal", state: if portal { CheckState::Pass } else { CheckState::Warning }, detail: if portal { "GlobalShortcuts interface present; registration still requires the desktop dialog" } else { "GlobalShortcuts interface unavailable. The in-app Save replay button remains available; no keyboard-monitoring permission is required" }.into() });
    }
    #[cfg(windows)]
    checks.push(Check {
        name: "global_shortcut",
        state: CheckState::Warning,
        detail: "Windows uses RegisterHotKey through the running controller; diagnostics does not register a key. Check the Save shortcut state reported by the controller.".into(),
    });
    let desktop = controller::default_socket_path().ok().and_then(|socket| {
        let mut client =
            ControllerClient::connect_with_timeout(&socket, Duration::from_secs(2)).ok()?;
        match client.send(&Command::DesktopStatus).ok()? {
            Reply::Desktop { status } => Some(status),
            _ => None,
        }
    });
    checks.push(match desktop {
        Some(status) => Check {
            name: "save_shortcut",
            state: if !status.shortcuts.is_empty() && status.shortcut_error.is_none() {
                CheckState::Pass
            } else {
                CheckState::Warning
            },
            detail: format!(
                "registered={}, count={}, setup_pending={}, error_present={}; key text omitted",
                !status.shortcuts.is_empty(),
                status.shortcuts.len(),
                status.shortcut_pending,
                status.shortcut_error.is_some()
            ),
        },
        None => Check {
            name: "controller",
            state: CheckState::Warning,
            detail: "No compatible answering controller. Diagnostics did not launch or stop one."
                .into(),
        },
    });
    DiagnosticReport {
        app_version: env!("CARGO_PKG_VERSION"),
        contract_version: CONTRACT_VERSION,
        os: std::env::consts::OS,
        architecture: std::env::consts::ARCH,
        graphical_session: {
            #[cfg(windows)]
            {
                "desktop"
            }
            #[cfg(not(windows))]
            {
                if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                    "wayland"
                } else if std::env::var_os("DISPLAY").is_some() {
                    "x11"
                } else {
                    "none"
                }
            }
        },
        checks,
    }
}

#[cfg(unix)]
fn portal_available() -> bool {
    (|| -> Result<bool> {
        let rt = tokio::runtime::Runtime::new()?;
        rt.block_on(async {
            let connection = zbus::Connection::session().await?;
            let proxy = zbus::Proxy::new(
                &connection,
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.DBus.Properties",
            )
            .await?;
            let version: zbus::OwnedVariant =
                proxy.call("Get", &("org.freedesktop.portal.GlobalShortcuts", "version")).await?;
            Ok(u32::try_from(version)? > 0)
        })
    })()
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_are_allowlisted_and_cannot_replace_files() {
        let report = DiagnosticReport {
            app_version: "test",
            contract_version: CONTRACT_VERSION,
            os: "linux",
            architecture: "x86_64",
            graphical_session: "none",
            checks: vec![],
        };
        let root = std::env::temp_dir().join(laqtah_media::library::new_clip_id());
        std::fs::create_dir(&root).unwrap();
        let path = root.join("report.json");
        report.save(&path).unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(report.save(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let value: serde_json::Value = serde_json::from_slice(&before).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 6);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
