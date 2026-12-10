// The interface opens a window, the controller does not.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use laqtah_controller::selftest::{SelfTestOptions, SelfTestReport};
use laqtah_media::library::Library;
use laqtah_storage::args::{self, Arguments};
use laqtah_ui::state::{Startup, View};

const USAGE: &str = "\
laqtah - local first game clipper

usage:
  laqtah                          open the interface (starts the recorder if needed)
  laqtah controller run           run only the background recorder
  laqtah command '<json>'         send one contract command to the running recorder
  laqtah doctor [--report <path>] read-only diagnostics, optionally saved as private JSON
  laqtah selftest [options]       run the capture feasibility checks

interface:
  --page <home|clips|settings>    open a workspace
  --open <clip id>                open a saved clip in the player at start

selftest options:
  --target <id>                   monitor name or portal          [first monitor]
  --audio <id>                    audio source, repeat for several
  --replay-seconds <n>            RAM replay length in seconds    [300]
  --early-save-after <n>          seconds before the first save   [10]
  --warmup <n>                    seconds the buffer fills         [20]
  --report <path>                 write the json report
";

fn main() {
    let arguments = std::env::args().skip(1).collect::<Vec<String>>();
    let parsed = match args::parse(arguments.clone()) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("error: {error:#}");
            std::process::exit(2);
        }
    };

    if parsed.has("version") {
        println!(
            "Laqtah {} (contract {})",
            env!("CARGO_PKG_VERSION"),
            laqtah_contract::CONTRACT_VERSION
        );
        return;
    }

    match parsed.positional.first().map(String::as_str) {
        Some("doctor") => {
            let report = laqtah_controller::diagnostics::collect();
            let result = if let Some(path) = parsed.value("report") {
                report.save(std::path::Path::new(path)).map(|_| println!("Diagnostic report saved. No media, source names, logs or tokens were included."))
            } else {
                report.to_json().map(|text| println!("{text}"))
            };
            if let Err(error) = result {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
            if !report.is_healthy() {
                std::process::exit(1);
            }
        }
        Some("controller") => {
            if let Err(error) = laqtah_controller::run_controller(Library::default_root()) {
                eprintln!("error: {error:#}");
                std::process::exit(1);
            }
        }
        Some("command") => {
            let payload =
                parsed.positional.get(1).map(String::as_str).unwrap_or("{\"command\":\"status\"}");
            let result =
                laqtah_client::parse_command(payload).and_then(laqtah_client::lifecycle::send);
            match result {
                Ok(reply) => println!("{}", serde_json::to_string(&reply).unwrap_or_default()),
                Err(error) => {
                    eprintln!("{error:#}");
                    std::process::exit(1);
                }
            }
        }
        Some("selftest") => {
            if let Err(error) = run_selftest(&parsed) {
                eprintln!("error: {error:#}");
                std::process::exit(1);
            }
        }
        Some("help") | Some("--help") => println!("{USAGE}"),
        _ => {
            if parsed.has("help") {
                println!("{USAGE}");
                return;
            }
            open_interface(&parsed, arguments);
        }
    }
}

/// Opens the Rune window. Unknown long options belong to Rune's own tooling (`--snap`,
/// `--scene`, …); the interface flags are removed before they reach it.
fn open_interface(parsed: &Arguments, arguments: Vec<String>) {
    let page = match parsed.value("page") {
        None | Some("home") => None,
        Some("clips") | Some("library") => Some(View::Library),
        Some("settings") => Some(View::Settings),
        Some(other) => {
            eprintln!("unknown page {other:?}; use home, clips or settings");
            std::process::exit(2);
        }
    };
    let startup = Startup { page, open_clip: parsed.value("open").map(str::to_owned) };
    if let Err(error) = laqtah_ui::run(startup, rune_arguments(arguments)) {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

fn rune_arguments(arguments: Vec<String>) -> Vec<String> {
    let mut result = Vec::new();
    let mut iterator = arguments.into_iter();
    while let Some(argument) = iterator.next() {
        match argument.as_str() {
            "--page" | "--open" => {
                let _ = iterator.next();
            }
            other if other.starts_with("--page=") || other.starts_with("--open=") => {}
            other => result.push(other.to_string()),
        }
    }
    result
}

/// Runs the capture feasibility checks.
fn run_selftest(arguments: &Arguments) -> anyhow::Result<()> {
    let mut config = laqtah_storage::config::CaptureConfig::default();
    if let Some(target) = arguments.value("target") {
        config.capture_target = target.to_string();
    } else if let Ok(targets) = laqtah_capabilities::capture_targets() {
        if let Some(monitor) =
            targets.iter().find(|target| target.kind == laqtah_contract::CaptureTargetKind::Monitor)
        {
            config.capture_target = monitor.id.clone();
        }
    }
    config.audio_sources = arguments.values("audio").iter().map(|s| s.to_string()).collect();
    if let Some(seconds) = arguments.value("replay-seconds") {
        config.replay_seconds = seconds.parse()?;
    }

    let options = SelfTestOptions {
        config,
        early_save_after: std::time::Duration::from_secs(
            arguments.value("early-save-after").and_then(|value| value.parse().ok()).unwrap_or(10),
        ),
        warmup: std::time::Duration::from_secs(
            arguments.value("warmup").and_then(|value| value.parse().ok()).unwrap_or(20),
        ),
        save_seconds: None,
        repeat_saves: 1,
        marker_command: None,
        marker_source: None,
        marker_frequency_hz: 3000.0,
        report_path: arguments.value("report").map(std::path::PathBuf::from),
        ffprobe_bin: "ffprobe".to_string(),
        ffmpeg_bin: "ffmpeg".to_string(),
    };

    let report: SelfTestReport = laqtah_controller::selftest::run(&options)?;
    report.print_summary();
    if !report.passed() {
        anyhow::bail!("the feasibility run reported failing checks");
    }
    Ok(())
}
