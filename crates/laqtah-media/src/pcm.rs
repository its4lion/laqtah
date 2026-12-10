//! Bounded random-access reader for the PCM WAV files prepared by FFmpeg.
use anyhow::{Context, Result, bail};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};
pub const RATE: u32 = 48_000;
pub struct Pcm {
    file: File,
    offset: u64,
    pub frames: u64,
}
impl Pcm {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        let mut header = [0; 12];
        file.read_exact(&mut header)?;
        if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
            bail!("Not a PCM WAV file");
        }
        let mut valid = false;
        let mut data = None;
        while file.stream_position()? + 8 <= size {
            let mut chunk = [0; 8];
            file.read_exact(&mut chunk)?;
            let length = u32::from_le_bytes(chunk[4..].try_into()?) as u64;
            let body = file.stream_position()?;
            if body.saturating_add(length) > size {
                bail!("Truncated WAV chunk");
            }
            if &chunk[..4] == b"fmt " {
                if length < 16 {
                    bail!("Invalid WAV format");
                }
                let mut fmt = [0; 16];
                file.read_exact(&mut fmt)?;
                let format = u16::from_le_bytes(fmt[..2].try_into()?);
                let channels = u16::from_le_bytes(fmt[2..4].try_into()?);
                let rate = u32::from_le_bytes(fmt[4..8].try_into()?);
                let bits = u16::from_le_bytes(fmt[14..16].try_into()?);
                valid = format == 1 && channels == 2 && rate == RATE && bits == 16;
            } else if &chunk[..4] == b"data" {
                data = Some((body, length));
                break;
            }
            file.seek(SeekFrom::Start(body + length + length % 2))?;
        }
        if !valid {
            bail!("Preview expects stereo 48 kHz 16-bit PCM");
        }
        let (offset, length) = data.context("Missing WAV data")?;
        Ok(Self { file, offset, frames: length / 4 })
    }
    pub fn read(&mut self, frame: u64, count: usize) -> Result<Vec<[f32; 2]>> {
        let available = self.frames.saturating_sub(frame).min(count as u64) as usize;
        let mut bytes = vec![0u8; available * 4];
        self.file.seek(SeekFrom::Start(self.offset + frame.min(self.frames) * 4))?;
        self.file.read_exact(&mut bytes)?;
        Ok(bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| {
                [
                    i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
                    i16::from_le_bytes([b[2], b[3]]) as f32 / 32768.0,
                ]
            })
            .collect())
    }
}
