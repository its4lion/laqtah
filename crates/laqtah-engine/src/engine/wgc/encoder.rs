//! FFmpeg supervision, multi-track output and the save-side remux/probe.
//!
//! FFmpeg is a sidecar resolved next to the installed executable, never from `PATH`. It is
//! assigned to a kill-on-close Job Object and writes fragmented MP4 to stdout, which
//! `replay::Parser` turns into the encoded ring. The worker owns this object; no COM interface
//! crosses a thread boundary.

use super::Shared;
use super::audio::AudioInput;
use crate::engine::replay::{Container, Parser, Ring, validate_candidate};
use anyhow::{Context, Result, bail};
use laqtah_contract::{CaptureSettings, VideoCodec, VideoEncoder};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::io::{BufRead, BufReader, Read};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::core::PCWSTR;

/// Where FFmpeg's encoded output goes.
pub(super) enum Output {
    /// A fragmented/Matroska stream parsed into the replay ring.
    Replay { ring: Arc<Mutex<Ring>> },
    /// One continuous Matroska file for a full session. The file is finalized on stop.
    Session { path: PathBuf },
}

/// The bundled FFmpeg child and its encoded-output reader.
pub(super) struct Encoder {
    child: Child,
    stdin: Option<ChildStdin>,
    job: Job,
    stdout_thread: Option<std::thread::JoinHandle<()>>,
    stderr_thread: Option<std::thread::JoinHandle<()>>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    /// Present for replay captures; `None` for a full session.
    ring: Option<Arc<Mutex<Ring>>>,
    /// Present for a full session; the intermediate file FFmpeg writes.
    session_path: Option<PathBuf>,
    stopping: Arc<AtomicBool>,
}

impl Encoder {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start(
        ffmpeg: &Path,
        settings: &CaptureSettings,
        input_width: u32,
        input_height: u32,
        audio_inputs: &[AudioInput],
        output: Output,
        shared: Arc<Shared>,
    ) -> Result<Self> {
        let (ring, session_path) = match output {
            Output::Replay { ring } => (Some(ring), None),
            Output::Session { path } => (None, Some(path)),
        };
        // A session always uses Matroska so a forced stop leaves readable clusters. Replay uses
        // fragmented MP4 except for VP8/VP9, which MP4 cannot carry.
        let container = if session_path.is_some()
            || matches!(settings.codec, VideoCodec::Vp8 | VideoCodec::Vp9)
        {
            Container::Matroska
        } else {
            Container::Fmp4
        };
        let encoder = choose_encoder(ffmpeg, settings, container)?;
        let args = ffmpeg_args(settings, input_width, input_height, audio_inputs, encoder);
        // The chosen path is visible to the controller log; a failed start also names it.
        eprintln!(
            "Laqtah Windows video: codec={:?} encoder={} placement={:?} container={:?}",
            settings.codec, encoder.name, settings.encoder, encoder.container
        );
        let output_file = match &session_path {
            Some(path) => Some(
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .with_context(|| {
                        format!("Could not create the full-session file at {}", path.display())
                    })?,
            ),
            None => None,
        };
        let mut command = Command::new(ffmpeg);
        command
            .args(&args)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW.0);
        match output_file {
            Some(file) => {
                command.stdout(Stdio::from(file));
            }
            None => {
                command.stdout(Stdio::piped());
            }
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                remove_quietly(session_path.as_deref());
                return Err(error).with_context(|| {
                    format!("Could not start the bundled FFmpeg at {}", ffmpeg.display())
                });
            }
        };

        let job = match Job::new().and_then(|job| {
            let process = HANDLE(child.as_raw_handle());
            job.assign(process)?;
            Ok(job)
        }) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                remove_quietly(session_path.as_deref());
                return Err(error.context("Could not put FFmpeg in its shutdown job object"));
            }
        };

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take().context("FFmpeg stderr was not piped")?;
        let stopping = Arc::new(AtomicBool::new(false));
        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(32)));

        let stdout_thread = match (stdout, ring.as_ref()) {
            (Some(stdout), Some(ring)) => {
                let ring = ring.clone();
                let shared = shared.clone();
                let stopping = stopping.clone();
                let tail = stderr_tail.clone();
                let container = encoder.container;
                Some(
                    std::thread::Builder::new()
                        .name("laqtah-wgc-replay-reader".into())
                        .spawn(move || {
                            read_fragments(stdout, ring, shared, stopping, tail, container)
                        })
                        .context("Could not start the replay reader")?,
                )
            }
            _ => None,
        };
        let stderr_thread = {
            let tail = stderr_tail.clone();
            std::thread::Builder::new()
                .name("laqtah-wgc-ffmpeg-stderr".into())
                .spawn(move || read_stderr(stderr, tail))
                .context("Could not start the FFmpeg stderr reader")?
        };

        // Detect a process that failed during encoder initialization before claiming a start.
        std::thread::sleep(Duration::from_millis(100));
        if let Some(status) = child.try_wait().context("Could not inspect FFmpeg")? {
            stopping.store(true, Ordering::Release);
            if let Some(thread) = stdout_thread {
                let _ = thread.join();
            }
            let _ = stderr_thread.join();
            let tail = stderr_tail
                .lock()
                .map(|tail| tail.iter().cloned().collect::<Vec<_>>().join("\n"))
                .unwrap_or_default();
            remove_quietly(session_path.as_deref());
            bail!(
                "FFmpeg {} ({:?}, {:?}) stopped during startup ({status}): {tail}",
                encoder.name,
                settings.codec,
                settings.encoder
            );
        }

        Ok(Self {
            child,
            stdin,
            job,
            stdout_thread,
            stderr_thread: Some(stderr_thread),
            stderr_tail,
            ring,
            session_path,
            stopping,
        })
    }

    /// Finalizes a full session: closes its inputs, waits for FFmpeg to write the trailer, and
    /// returns the intermediate Matroska file. A timeout or nonzero exit keeps the file.
    pub(super) fn finish_session(mut self) -> Result<PathBuf> {
        let path = self
            .session_path
            .take()
            .context("This capture is not a full-session recorder")?;
        self.stopping.store(true, Ordering::Release);
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(None) => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    bail!(
                        "FFmpeg did not finish writing the full session in time. The unfinished \
                         file was preserved at {}.",
                        path.display()
                    );
                }
                Err(error) => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return Err(error).with_context(|| {
                        format!(
                            "Could not wait for FFmpeg to finish the full session. The unfinished \
                             file was preserved at {}",
                            path.display()
                        )
                    });
                }
            }
        };
        if let Some(thread) = self.stdout_thread.take() {
            let _ = thread.join();
        }
        if let Some(thread) = self.stderr_thread.take() {
            let _ = thread.join();
        }
        if !status.success() {
            bail!(
                "FFmpeg stopped while writing the full session ({status}): {}. The unfinished \
                 file was preserved at {}.",
                self.stderr_tail(),
                path.display()
            );
        }
        Ok(path)
    }

    pub(super) fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.stdin.take()
    }

    pub(super) fn ring(&self) -> Option<Arc<Mutex<Ring>>> {
        self.ring.clone()
    }

    pub(super) fn stderr_tail(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|tail| tail.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }

    /// Stops the encoder. The replay ring is already independent of this process, so there is
    /// nothing to finalize; killing the child also breaks a capture thread blocked in a pipe write
    /// before the worker joins it.
    pub(super) fn stop(mut self) {
        self.stopping.store(true, Ordering::Release);
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(thread) = self.stdout_thread.take() {
            let _ = thread.join();
        }
        if let Some(thread) = self.stderr_thread.take() {
            let _ = thread.join();
        }
        // `job` is dropped here; JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE also covers a missed child.
        let _ = &self.job;
    }
}

/// A kill-on-close Win32 job object for FFmpeg and any future helper child.
struct Job(HANDLE);

impl Job {
    fn new() -> Result<Self> {
        let handle = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
            .context("Could not create the FFmpeg job object")?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of_val(&info) as u32,
            )
        }
        .context("Could not configure the FFmpeg job object")?;
        Ok(Self(handle))
    }

    fn assign(&self, process: HANDLE) -> Result<()> {
        unsafe { AssignProcessToJobObject(self.0, process) }
            .context("Could not assign FFmpeg to its shutdown job")
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn read_fragments(
    mut stdout: std::process::ChildStdout,
    ring: Arc<Mutex<Ring>>,
    shared: Arc<Shared>,
    stopping: Arc<AtomicBool>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    container: Container,
) {
    let mut parser = Parser::new(container);
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match stdout.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                let Ok(mut ring) = ring.lock() else {
                    shared.fail("The replay buffer lock was poisoned");
                    return;
                };
                let disk = ring.is_disk();
                if let Err(error) = parser.push(&buffer[..read], &mut ring) {
                    drop(ring);
                    let stop =
                        if disk { "Disk replay write failed" } else { "The replay buffer failed" };
                    shared.fail(format!(
                        "{stop}: {error:#}. The capture was stopped instead of silently dropping replay history; free space on the replay drive or choose RAM storage, then start again."
                    ));
                    return;
                }
            }
            Err(_) => break,
        }
        if stopping.load(Ordering::Acquire) {
            break;
        }
    }
    if !stopping.load(Ordering::Acquire) {
        let detail = stderr_tail
            .lock()
            .ok()
            .and_then(|tail| tail.back().cloned())
            .map(|line| format!(": {line}"))
            .unwrap_or_default();
        shared.fail(format!("The video encoder stopped unexpectedly{detail}"));
    }
}

fn read_stderr(mut stderr: std::process::ChildStderr, tail: Arc<Mutex<VecDeque<String>>>) {
    let mut reader = BufReader::new(&mut stderr);
    let mut line = String::new();
    while reader.read_line(&mut line).is_ok_and(|read| read > 0) {
        if let Ok(mut tail) = tail.lock() {
            if tail.len() == 32 {
                tail.pop_front();
            }
            tail.push_back(line.trim_end().to_string());
        }
        line.clear();
    }
}

#[derive(Clone, Copy, Debug)]
struct EncoderChoice {
    name: &'static str,
    container: Container,
}

/// Chooses an encoder that the bundled build lists. `Auto` prefers hardware but may use the
/// software encoder; `Gpu` never falls back to CPU, and `Cpu` uses only the software encoder.
/// Availability is confirmed by FFmpeg initialization; startup failures name the choice.
fn choose_encoder(
    ffmpeg: &Path,
    settings: &CaptureSettings,
    container: Container,
) -> Result<EncoderChoice> {
    let candidates = encoder_candidates(settings.codec, settings.encoder)?;
    let output = Command::new(ffmpeg)
        .args(["-hide_banner", "-encoders"])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .with_context(|| format!("Could not query encoders from {}", ffmpeg.display()))?;
    if !output.status.success() {
        bail!("FFmpeg could not list its encoders: {}", String::from_utf8_lossy(&output.stderr));
    }
    let encoders = String::from_utf8_lossy(&output.stdout);
    for candidate in &candidates {
        if encoders.lines().any(|line| line.split_whitespace().nth(1) == Some(candidate)) {
            return Ok(EncoderChoice { name: candidate, container });
        }
    }
    if settings.encoder == VideoEncoder::Gpu {
        bail!(
            "The bundled FFmpeg has no GPU {:?} encoder (tried {}). Choose Auto or CPU; Laqtah will not silently fall back to software.",
            settings.codec,
            candidates.join(", ")
        );
    }
    bail!(
        "The bundled FFmpeg has no {:?} encoder (tried {}). Choose another codec or encoder.",
        settings.codec,
        candidates.join(", ")
    )
}

fn encoder_candidates(codec: VideoCodec, placement: VideoEncoder) -> Result<Vec<&'static str>> {
    let gpu: &[&str] = match codec {
        VideoCodec::H264 => &["h264_nvenc", "h264_qsv", "h264_amf"],
        VideoCodec::Hevc => &["hevc_nvenc", "hevc_qsv", "hevc_amf"],
        VideoCodec::Av1 => &["av1_nvenc", "av1_qsv", "av1_amf"],
        VideoCodec::Vp8 => &[],
        VideoCodec::Vp9 => &[],
    };
    let software: &[&str] = match codec {
        VideoCodec::H264 => &["libx264"],
        VideoCodec::Hevc => &["libx265"],
        VideoCodec::Av1 => &["libsvtav1", "libaom-av1"],
        VideoCodec::Vp8 => &["libvpx"],
        VideoCodec::Vp9 => &["libvpx-vp9"],
    };
    Ok(match placement {
        VideoEncoder::Cpu => software.to_vec(),
        VideoEncoder::Gpu if gpu.is_empty() => {
            bail!(
                "GPU encoding for {:?} is not supported by the Windows backend. Choose CPU or another codec; no software fallback was used.",
                codec
            );
        }
        VideoEncoder::Gpu => gpu.to_vec(),
    })
}

fn ffmpeg_args(
    settings: &CaptureSettings,
    input_width: u32,
    input_height: u32,
    audio_inputs: &[AudioInput],
    encoder: EncoderChoice,
) -> Vec<String> {
    let fps = settings.quality.fps.max(1);
    let width = even(settings.quality.width.max(2));
    let height = even(settings.quality.height.max(2));
    let gop = (fps * 2).to_string();
    let mut args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "bgra".into(),
        "-s".into(),
        format!("{input_width}x{input_height}"),
        "-framerate".into(),
        fps.to_string(),
        "-i".into(),
        "pipe:0".into(),
    ];
    for input in audio_inputs {
        args.extend([
            "-f".into(),
            "s16le".into(),
            "-ar".into(),
            input.sample_rate.to_string(),
            "-ac".into(),
            "2".into(),
            "-i".into(),
            input.pipe_path.clone(),
        ]);
    }

    if settings.has_compatibility_mix() && audio_inputs.len() > 1 {
        let mut chain = String::new();
        let mut labels = String::new();
        for index in 0..audio_inputs.len() {
            chain.push_str(&format!("[{}:a]aresample=48000[a{index}];", index + 1));
            labels.push_str(&format!("[a{index}]"));
        }
        chain.push_str(&format!(
            "{labels}amix=inputs={}:normalize=0:dropout_transition=0[mix]",
            audio_inputs.len()
        ));
        args.extend(["-filter_complex".into(), chain]);
    }

    args.extend(["-map".into(), "0:v".into()]);
    if settings.has_compatibility_mix() && audio_inputs.len() > 1 {
        args.extend(["-map".into(), "[mix]".into()]);
    }
    for index in 0..audio_inputs.len() {
        args.extend(["-map".into(), format!("{}:a", index + 1)]);
    }

    args.extend([
        "-c:v".into(),
        encoder.name.into(),
        "-b:v".into(),
        format!("{}k", settings.video_bitrate_kbps),
        "-vf".into(),
        format!("scale={width}:{height}:flags=bicubic,format=yuv420p"),
        "-g".into(),
        gop.clone(),
        "-keyint_min".into(),
        gop.clone(),
    ]);
    // These rate-control options are accepted by the H.264/HEVC/AV1 encoders. libvpx uses
    // its own rate-control options, so it gets a simple target bitrate.
    if !matches!(settings.codec, VideoCodec::Vp8 | VideoCodec::Vp9) {
        args.extend([
            "-maxrate".into(),
            format!("{}k", settings.video_bitrate_kbps),
            "-bufsize".into(),
            format!("{}k", settings.video_bitrate_kbps.saturating_mul(2)),
            "-sc_threshold".into(),
            "0".into(),
        ]);
    }
    args.extend(encoder_preset(encoder.name));
    // TODO(windows): when the contract grows a per-source noise-suppression flag, add an
    // `afftdn` (or `arnndn` with a bundled model) filter for microphone inputs only. The current
    // contract has no such flag, so recording must not silently alter the microphone.
    args.extend([
        "-ar".into(),
        "48000".into(),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        format!("{}k", settings.audio_bitrate_kbps),
    ]);
    if encoder.container == Container::Fmp4 {
        args.extend(["-movflags".into(), "+frag_keyframe+empty_moov+default_base_moof".into()]);
    } else {
        // Matroska is used for VP8/VP9 because MP4 is not a valid container for them. AAC is
        // valid in Matroska, unlike WebM without an Opus/Vorbis transcode.
        args.extend(["-cluster_time_limit".into(), "2000".into()]);
    }
    args.extend(["-flush_packets".into(), "1".into()]);
    args.extend(["-f".into(), encoder.container.ffmpeg_format().into(), "pipe:1".into()]);
    args
}

fn encoder_preset(encoder: &str) -> Vec<String> {
    match encoder {
        "h264_nvenc" | "hevc_nvenc" | "av1_nvenc" => {
            vec!["-preset".into(), "p5".into(), "-tune".into(), "hq".into()]
        }
        "h264_qsv" | "hevc_qsv" | "av1_qsv" => vec!["-preset".into(), "medium".into()],
        "h264_amf" | "hevc_amf" | "av1_amf" => {
            vec!["-quality".into(), "balanced".into()]
        }
        "libx264" | "libx265" => {
            vec!["-preset".into(), "veryfast".into(), "-tune".into(), "zerolatency".into()]
        }
        "libsvtav1" => vec!["-preset".into(), "8".into()],
        "libaom-av1" => {
            vec!["-cpu-used".into(), "6".into(), "-row-mt".into(), "1".into()]
        }
        "libvpx" => vec!["-deadline".into(), "realtime".into(), "-cpu-used".into(), "5".into()],
        "libvpx-vp9" => vec![
            "-deadline".into(),
            "realtime".into(),
            "-cpu-used".into(),
            "5".into(),
            "-row-mt".into(),
            "1".into(),
        ],
        _ => Vec::new(),
    }
}

fn even(value: u32) -> u32 {
    if value.is_multiple_of(2) { value } else { value.saturating_sub(1).max(2) }
}

/// Writes a ring snapshot to `inbox`, remuxes it to a fast-start MP4, probes the stream layout
/// and atomically renames the result. The snapshot remains on disk if remuxing or probing fails.
pub(super) fn remux_and_probe(
    ffmpeg: &Path,
    ffprobe: &Path,
    candidate: &[u8],
    expected_audio_tracks: usize,
    inbox: &Path,
) -> Result<PathBuf> {
    validate_candidate(candidate, expected_audio_tracks)?;
    std::fs::create_dir_all(inbox).context("Could not create the capture inbox")?;
    let id = save_id();
    let matroska_input = candidate.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]);
    let snapshot = snapshot_path(inbox, &id, matroska_input);
    std::fs::write(&snapshot, candidate).context("Could not write the replay snapshot")?;
    finalize_candidate(
        ffmpeg,
        ffprobe,
        &snapshot,
        matroska_input,
        expected_audio_tracks,
        inbox,
        &id,
    )
}

/// Removes an intermediate session file after a failed start. Missing is not an error.
fn remove_quietly(path: Option<&Path>) {
    if let Some(path) = path {
        let _ = std::fs::remove_file(path);
    }
}

/// A unique save id shared by the snapshot file and the final recording name.
pub(super) fn save_id() -> String {
    format!(
        "{}-{}",
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis(),
        std::process::id()
    )
}

/// The intermediate `.part` path for one save. Disk rings stream their selected ranges here
/// before the existing remux/probe/rename path runs.
pub(super) fn snapshot_path(inbox: &Path, id: &str, matroska_input: bool) -> PathBuf {
    inbox.join(format!(".laqtah-{id}.{}", if matroska_input { "mkv.part" } else { "fmp4.part" }))
}

/// Finalizes the continuous Matroska file a full session wrote. The file is probed, remuxed for
/// a seekable index, and renamed to its product name. A failed remux keeps the valid Matroska.
pub(super) fn finalize_session(
    ffmpeg: &Path,
    ffprobe: &Path,
    snapshot: &Path,
    expected_audio_tracks: usize,
    inbox: &Path,
    id: &str,
) -> Result<PathBuf> {
    validate_snapshot_file(snapshot)?;
    finalize_candidate(ffmpeg, ffprobe, snapshot, true, expected_audio_tracks, inbox, id)
}

/// Checks that a disk snapshot reached the intermediate file. The full validation is the
/// FFprobe stream layout in [`finalize_candidate`].
pub(super) fn validate_snapshot_file(path: &Path) -> Result<()> {
    let length = std::fs::metadata(path)
        .with_context(|| format!("Could not inspect the replay snapshot {}", path.display()))?
        .len();
    if length < 16 {
        bail!("The replay buffer has no complete encoded fragment yet");
    }
    Ok(())
}

/// Remuxes an already-written intermediate snapshot, probes it and atomically renames it. The
/// snapshot is removed only after a successful final rename; a failed save preserves it.
pub(super) fn finalize_candidate(
    ffmpeg: &Path,
    ffprobe: &Path,
    snapshot: &Path,
    matroska_input: bool,
    expected_audio_tracks: usize,
    inbox: &Path,
    id: &str,
) -> Result<PathBuf> {
    let (candidate_path, container) = if matroska_input {
        // VP8/VP9 are Matroska-only here, and AAC is valid in Matroska but not in WebM. The
        // remux target must differ from the snapshot: FFmpeg cannot read and write one file.
        let matroska = inbox.join(format!(".laqtah-{id}.remux.mkv.part"));
        if remux_to(ffmpeg, snapshot, &matroska, "matroska") {
            (matroska, "mkv")
        } else {
            (snapshot.to_path_buf(), "mkv")
        }
    } else {
        let remuxed = inbox.join(format!(".laqtah-{id}.mp4.part"));
        if remux_to(ffmpeg, snapshot, &remuxed, "mp4") {
            (remuxed.clone(), "mp4")
        } else {
            // MP4 is the preferred container; Matroska is the fallback when this build's MP4
            // muxer rejects the exact multi-track layout.
            let matroska = inbox.join(format!(".laqtah-{id}.mkv.part"));
            if remux_to(ffmpeg, snapshot, &matroska, "matroska") {
                (matroska, "mkv")
            } else {
                (snapshot.to_path_buf(), "mp4")
            }
        }
    };

    let layout = probe(ffprobe, &candidate_path)?;
    if layout.video != 1 || layout.audio != expected_audio_tracks || layout.duration <= 0.0 {
        bail!(
            "Engine saved an unexpected stream layout (video {}, audio {}, duration {:.2}s); \
             file preserved at {}",
            layout.video,
            layout.audio,
            layout.duration,
            candidate_path.display()
        );
    }

    let final_path = inbox.join(format!("Laqtah-{id}.{container}"));
    match std::fs::rename(&candidate_path, &final_path) {
        Ok(()) => {
            if snapshot.exists() && snapshot != final_path {
                let _ = std::fs::remove_file(snapshot);
            }
            Ok(final_path)
        }
        Err(error) => {
            // Never delete the only copy. The controller can still adopt the preserved file.
            eprintln!(
                "Laqtah could not rename {} to {}: {error}; preserving the written file",
                candidate_path.display(),
                final_path.display()
            );
            Ok(candidate_path)
        }
    }
}

fn remux_to(ffmpeg: &Path, input: &Path, output: &Path, format: &str) -> bool {
    let copy_flags: &[&str] = if format == "mp4" { &["-movflags", "+faststart"] } else { &[] };
    Command::new(ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(input)
        .args(["-map", "0", "-c", "copy"])
        .args(copy_flags)
        .args(["-f", format])
        .arg(output)
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .is_ok_and(|output| output.status.success())
}

#[derive(Debug)]
struct StreamLayout {
    video: usize,
    audio: usize,
    duration: f64,
}

fn probe(ffprobe: &Path, path: &Path) -> Result<StreamLayout> {
    let output = Command::new(ffprobe)
        .args(["-v", "error", "-show_entries", "stream=codec_type", "-of", "csv=p=0"])
        .arg(path)
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .context("Could not run the bundled FFprobe")?;
    if !output.status.success() {
        bail!("FFprobe rejected the saved file: {}", String::from_utf8_lossy(&output.stderr));
    }
    let mut video = 0;
    let mut audio = 0;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        match line.trim().trim_end_matches(',') {
            "video" => video += 1,
            "audio" => audio += 1,
            _ => {}
        }
    }

    let duration_output = Command::new(ffprobe)
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1"])
        .arg(path)
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .context("Could not read the saved file duration")?;
    let duration = String::from_utf8_lossy(&duration_output.stdout).trim().parse().unwrap_or(0.0);
    Ok(StreamLayout { video, audio, duration })
}

/// Resolves the sidecar next to the executable. No `PATH` lookup is used for the installed
/// product; the environment override exists so a developer can point at a local build.
pub(super) fn ffmpeg_path() -> Result<PathBuf> {
    sidecar("LAQTAH_FFMPEG", "ffmpeg.exe")
}

pub(super) fn ffprobe_path() -> Result<PathBuf> {
    sidecar("LAQTAH_FFPROBE", "ffprobe.exe")
}

fn sidecar(env_name: &str, file_name: &str) -> Result<PathBuf> {
    if let Ok(value) = std::env::var(env_name) {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Ok(path);
        }
        bail!("{env_name} points to {}, but it is not a file", path.display());
    }
    let executable = std::env::current_exe().context("Could not find the running executable")?;
    let directory = executable.parent().context("The executable has no parent directory")?;
    let path = directory.join(file_name);
    if path.is_file() {
        Ok(path)
    } else {
        bail!(
            "The bundled {file_name} was not found next to {}; reinstall Laqtah or set {env_name}",
            executable.display()
        )
    }
}

/// Best-effort startup check used before the worker spends time opening audio.
pub(super) fn ensure_sidecars() -> Result<(PathBuf, PathBuf)> {
    Ok((ffmpeg_path()?, ffprobe_path()?))
}
