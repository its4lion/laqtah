//! Starts the recorder as a separate owned process; closing a window never kills capture.

use crate::client::ControllerClient;
use crate::default_socket_path;
use anyhow::{Context, Result};
use laqtah_contract::{Command, Reply};
use std::{
    process::{Command as Process, Stdio},
    time::{Duration, Instant},
};

/// Makes sure a compatible recorder is running.
///
/// The application has one binary: the `laqtah` entry point handles both the interface and the
/// `controller run` subcommand, so `current_exe` is always the right process to spawn.
pub fn ensure_controller() -> Result<()> {
    let socket = default_socket_path()?;

    match probe(&socket) {
        Probe::Ready => return Ok(()),
        Probe::WrongVersion => {
            anyhow::bail!(
                "A recorder from another Laqtah version is still running. Save your replay and quit that recorder before reopening the updated app. Unsaved history was not discarded."
            );
        }
        Probe::Quitting => {
            anyhow::bail!("Laqtah is still quitting. Open it again once shutdown has finished.")
        }
        Probe::Absent => {}
    }

    let exe = std::env::current_exe()?;
    let logs = laqtah_storage::config::Paths::state_dir()?.join("logs");
    std::fs::create_dir_all(&logs)?;
    let log =
        std::fs::OpenOptions::new().create(true).append(true).open(logs.join("controller.log"))?;
    let mut command = Process::new(exe);
    command.args(["controller", "run"]).stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn()?;

    for _ in 0..100 {
        if probe(&socket) == Probe::Ready {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            anyhow::bail!("Recorder failed to start: {status}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!("Recorder did not start; inspect its local log")
}

/// What is answering on the recorder socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    /// A compatible recorder is running.
    Ready,
    /// A recorder of a different contract version is running.
    WrongVersion,
    Quitting,
    /// Nothing is running.
    Absent,
}

/// Asks the recorder for its state without changing anything.
fn probe(socket: &std::path::Path) -> Probe {
    let Ok(mut client) = ControllerClient::connect_with_timeout(socket, Duration::from_secs(2))
    else {
        return Probe::Absent;
    };
    match client.send(&Command::Status) {
        Ok(_) => {
            let quitting = ControllerClient::connect_with_timeout(socket, Duration::from_secs(2))
                .and_then(|mut client| client.send(&Command::DesktopStatus))
                .is_ok_and(|reply| matches!(reply, Reply::Desktop { status } if status.quitting));
            if quitting { Probe::Quitting } else { Probe::Ready }
        }
        Err(error) => {
            if error.to_string().contains("versions differ") {
                Probe::WrongVersion
            } else {
                Probe::Absent
            }
        }
    }
}

/// Sends one command to the running recorder.
pub fn send(command: Command) -> Result<Reply> {
    let socket = default_socket_path()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut client = ControllerClient::connect(&socket).context("Recorder unavailable")?;
    loop {
        match client.send(&command) {
            Ok(reply) => return Ok(reply),
            Err(error) => {
                // A recorder that is still starting may not answer yet.
                if Instant::now() > deadline {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn an_older_controller_is_identified_without_sending_shutdown() {
        use std::{
            io::{BufRead, BufReader, Write},
            os::unix::net::UnixListener,
        };
        let root = std::env::temp_dir().join(laqtah_storage::storage::new_clip_id());
        std::fs::create_dir(&root).unwrap();
        let socket = root.join("controller.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(connection.try_clone().unwrap()).read_line(&mut line).unwrap();
            let value: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(value["command"], "status");
            assert_eq!(value["contract_version"], laqtah_contract::CONTRACT_VERSION);
            writeln!(
                connection,
                "{{\"reply\":\"error\",\"message\":\"versions differ\",\"contract_version\":{}}}",
                laqtah_contract::CONTRACT_VERSION - 1,
            )
            .unwrap();
        });
        assert_eq!(probe(&socket), Probe::WrongVersion);
        server.join().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
