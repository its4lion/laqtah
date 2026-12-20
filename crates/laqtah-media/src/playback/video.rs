use super::*;
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, TrySendError},
    time::Duration,
};
#[derive(Clone)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub seconds: f64,
    pub rgba: Vec<u8>,
}
pub struct Video {
    stop: Stop,
    child: Arc<Mutex<Child>>,
    frames: Receiver<Picture>,
    error: Arc<Mutex<Option<String>>>,
}
impl Video {
    pub fn start(clip: &PreparedClip, at: f64) -> Result<Self> {
        let width = clip.width.clamp(2, 1280) / 2 * 2;
        let height =
            ((clip.height as f64 * width as f64 / clip.width.max(1) as f64).round() as u32).max(2)
                / 2
                * 2;
        let mut child = Command::new(crate::tools::ffmpeg())
            .args(["-v", "error", "-nostdin", "-threads", "2", "-ss", &at.to_string(), "-i"])
            .arg(&clip.path)
            .args([
                "-an",
                "-vf",
                &format!("scale={width}:{height},fps=30"),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = child.stdout.take().context("Missing video pipe")?;
        let child = Arc::new(Mutex::new(child));
        let stop = Stop::new();
        let cancel = stop.clone();
        let error = Arc::new(Mutex::new(None));
        let errors = error.clone();
        let child_status = child.clone();
        let (tx, rx) = mpsc::sync_channel(2);
        std::thread::Builder::new().name("preview-video".into()).spawn(move || {
            let mut index = 0u64;
            while !cancel.stopped() {
                let mut data = vec![0u8; width as usize * height as usize * 4];
                if stdout.read_exact(&mut data).is_err() {
                    break;
                }
                let mut frame =
                    Picture { width, height, seconds: at + index as f64 / 30.0, rgba: data };
                index += 1;
                loop {
                    match tx.try_send(frame) {
                        Ok(()) => break,
                        Err(TrySendError::Full(f)) => {
                            frame = f;
                            if cancel.stopped() {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => return,
                    }
                }
            }
            if !cancel.stopped()
                && let Ok(mut child) = child_status.lock()
            {
                match child.wait() {
                    Ok(s) if !s.success() => {
                        if let Ok(mut e) = errors.lock() {
                            *e = Some("Video decoder stopped unexpectedly".into());
                        }
                    }
                    Err(e) => {
                        if let Ok(mut out) = errors.lock() {
                            *out = Some(e.to_string());
                        }
                    }
                    _ => {}
                }
            }
        })?;
        Ok(Self { stop, child, frames: rx, error })
    }
    pub fn next(&self) -> Option<Picture> {
        self.frames.try_recv().ok()
    }
    pub fn error(&self) -> Option<String> {
        self.error.lock().ok()?.clone()
    }
}
impl Drop for Video {
    fn drop(&mut self) {
        self.stop.0.store(true, Ordering::Relaxed);
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_and_streaming_frames_both_preserve_rgb_channels() -> Result<()> {
        let path = std::env::temp_dir()
            .join(format!("laqtah-color-{}.ppm", laqtah_storage::storage::new_clip_id()));
        let strip = [[255, 0, 0], [255, 0, 0], [0, 255, 0], [0, 255, 0], [0, 0, 255], [0, 0, 255]];
        let mut ppm = b"P6\n6 2\n255\n".to_vec();
        for rgb in strip.iter().cycle().take(12) {
            ppm.extend_from_slice(rgb);
        }
        std::fs::write(&path, ppm)?;
        let result: Result<()> = (|| {
            let clip = PreparedClip {
                clip_id: "color-test".into(),
                path: path.to_string_lossy().into_owned(),
                duration_seconds: 1.0,
                width: 6,
                height: 2,
                tracks: Vec::new(),
            };
            let still = decode_frame("ffmpeg", &path, 0.0)?;
            let decoder = Video::start(&clip, 0.0)?;
            let streaming = decoder.frames.recv_timeout(Duration::from_secs(5))?;
            let expected: Vec<u8> =
                strip.iter().cycle().take(12).flat_map(|&[r, g, b]| [r, g, b, 255]).collect();
            assert_eq!(still.rgba, expected);
            assert_eq!(streaming.rgba, expected);
            drop(decoder);
            Ok(())
        })();
        let cleanup = std::fs::remove_file(&path);
        result?;
        #[cfg(windows)]
        {
            // Windows can briefly keep the decoded PPM open after the child exits.
            // The temporary file is disposable; do not fail the test on that lock.
            let _ = cleanup;
            Ok(())
        }
        #[cfg(not(windows))]
        {
            cleanup?;
            Ok(())
        }
    }
}
