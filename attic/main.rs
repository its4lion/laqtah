// The interface opens a window, the controller does not.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use clip_core::core::args::{self, Arguments};
use clip_core::core::library::Library;
use clip_core::selftest::{SelfTestOptions, SelfTestReport};

const USAGE: &str = "\
clip - local first game clipper

usage:
  clip                          open the interface (starts the recorder if needed)
  clip controller run           run only the background recorder
  clip command '<json>'         send one contract command to the running recorder
  clip doctor [--report <path>] read-only diagnostics, optionally saved as private JSON
  clip selftest [options]       run the capture feasibility checks
  clip --open <clip id>        open a clip in the editor at start

selftest options:
  --target <id>                 monitor name or portal          [first monitor]
  --audio <id>                  audio source, repeat for several
  --replay-seconds <n>          RAM replay length in seconds    [300]
  --early-save-after <n>        seconds before the first save   [10]
  --warmup <n>                  seconds the buffer fills         [20]
  --report <path>               write the json report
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
            "Clip {} (contract {})",
            env!("CARGO_PKG_VERSION"),
            clip_core::core::contract::CONTRACT_VERSION
        );
        return;
    }

    match parsed.positional.first().map(String::as_str) {
        Some("doctor") => {
            let report = clip_core::core::diagnostics::collect();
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
            if let Err(error) = clip_core::run_controller(Library::default_root()) {
                eprintln!("error: {error:#}");
                std::process::exit(1);
            }
        }
        Some("command") => {
            let payload =
                parsed.positional.get(1).map(String::as_str).unwrap_or("{\"command\":\"status\"}");
            let result = clip_core::core::controller::parse_command(payload)
                .and_then(clip_core::core::lifecycle::send);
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
            clip_core::run();
        }
    }
}

/// Runs the capture feasibility checks.
fn run_selftest(arguments: &Arguments) -> anyhow::Result<()> {
    let mut config = clip_core::core::config::CaptureConfig::default();
    if let Some(target) = arguments.value("target") {
        config.capture_target = target.to_string();
    } else if let Ok(targets) = clip_core::core::capabilities::capture_targets() {
        if let Some(monitor) = targets
            .iter()
            .find(|target| target.kind == clip_core::core::contract::CaptureTargetKind::Monitor)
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

    let report: SelfTestReport = clip_core::selftest::run(&options)?;
    report.print_summary();
    if !report.passed() {
        anyhow::bail!("the feasibility run reported failing checks");
    }
    Ok(())
}
