//! SubRip (`.srt`) caption import and export.
//!
//! Captions are stored in the edit model as timeline cues and burned into the picture on
//! export. Importing and exporting SRT lets captions travel between Laqtah and other editors.

use anyhow::{Context, Result, bail};
use laqtah_contract::CaptionCue;
use laqtah_storage::storage;

/// Parses SubRip text into caption cues, assigning fresh ids.
pub fn parse_srt(input: &str) -> Result<Vec<CaptionCue>> {
    let text =
        input.strip_prefix('\u{feff}').unwrap_or(input).replace("\r\n", "\n").replace('\r', "\n");
    let mut cues = Vec::new();
    for block in text.split("\n\n") {
        let block = block.trim_matches('\n');
        if block.trim().is_empty() {
            continue;
        }
        let lines: Vec<&str> = block.lines().map(str::trim_end).collect();
        let timing_index = lines
            .iter()
            .position(|line| line.contains("-->"))
            .with_context(|| format!("Caption block {} has no timing line", cues.len() + 1))?;
        // The optional numeric cue index is the line before the timing line.
        let timing = lines[timing_index];
        let (start_text, rest) = timing.split_once("-->").context("Invalid caption timing")?;
        let end_text = rest.split_whitespace().next().context("Missing caption end time")?;
        let start = parse_timestamp(start_text.trim())?;
        let end = parse_timestamp(end_text)?;
        if end <= start {
            bail!("Caption cue {} ends before it starts", cues.len() + 1);
        }
        let body = lines[timing_index + 1..].join("\n").trim().to_string();
        if body.is_empty() {
            bail!("Caption cue {} has no text", cues.len() + 1);
        }
        if body.chars().count() > 1000 {
            bail!("Caption cue {} is longer than 1000 characters", cues.len() + 1);
        }
        if cues.len() >= 500 {
            bail!("Too many captions (limit 500)");
        }
        cues.push(CaptionCue {
            id: format!("caption-{}", storage::new_clip_id()),
            start,
            end,
            text: body,
            layer: 0,
        });
    }
    if cues.is_empty() {
        bail!("No caption cues were found in the file");
    }
    cues.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    Ok(cues)
}

fn parse_timestamp(value: &str) -> Result<f64> {
    let value = value.trim();
    let (clock, millis) = match value.rsplit_once([',', '.']) {
        Some((clock, millis)) => (clock, Some(millis)),
        None => (value, None),
    };
    let mut parts = clock.split(':');
    let hours: u64 = parts.next().context("Missing caption hours")?.parse()?;
    let minutes: u64 = parts.next().context("Missing caption minutes")?.parse()?;
    let seconds: f64 = parts.next().context("Missing caption seconds")?.parse()?;
    if parts.next().is_some()
        || minutes >= 60
        || !seconds.is_finite()
        || seconds >= 60.0
        || seconds < 0.0
    {
        bail!("Invalid caption timestamp {value}");
    }
    let fraction = match millis {
        Some(ms) => {
            if ms.is_empty() || ms.len() > 3 || !ms.chars().all(|c| c.is_ascii_digit()) {
                bail!("Invalid caption milliseconds in {value}");
            }
            let digits: String = format!("{ms:0<3}");
            digits.parse::<f64>()? / 1000.0
        }
        None => 0.0,
    };
    Ok(hours as f64 * 3600.0 + minutes as f64 * 60.0 + seconds.floor() + fraction)
}

/// Formats caption cues as SubRip text ordered by start time.
pub fn format_srt(cues: &[CaptionCue]) -> String {
    let mut sorted: Vec<&CaptionCue> = cues.iter().collect();
    sorted.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = String::new();
    for (index, cue) in sorted.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            index + 1,
            format_timestamp(cue.start),
            format_timestamp(cue.end),
            cue.text.trim()
        ));
    }
    out
}

fn format_timestamp(seconds: f64) -> String {
    let total_ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_seconds = total_ms / 1000;
    let secs = total_seconds % 60;
    let minutes = (total_seconds / 60) % 60;
    let hours = total_seconds / 3600;
    format!("{hours:02}:{minutes:02}:{secs:02},{ms:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_round_trips_and_accepts_crlf_and_missing_indexes() -> Result<()> {
        let source = "1\r\n00:00:01,250 --> 00:00:03,500\r\nHello there\r\nsecond line\r\n\r\n00:01:00.000 --> 00:01:02,000\r\nSecond cue\r\n";
        let cues = parse_srt(source)?;
        assert_eq!(cues.len(), 2);
        assert!((cues[0].start - 1.25).abs() < 1e-6);
        assert!((cues[0].end - 3.5).abs() < 1e-6);
        assert_eq!(cues[0].text, "Hello there\nsecond line");
        assert!((cues[1].start - 60.0).abs() < 1e-6);
        let formatted = format_srt(&cues);
        assert!(formatted.contains("1\n00:00:01,250 --> 00:00:03,500\nHello there\nsecond line"));
        let again = parse_srt(&formatted)?;
        assert_eq!(again.len(), 2);
        assert_eq!(again[0].text, cues[0].text);
        assert_eq!(again[1].text, cues[1].text);
        Ok(())
    }

    #[test]
    fn srt_rejects_bad_timing_and_empty_files() {
        assert!(parse_srt("").is_err());
        assert!(parse_srt("1\n00:00:03,000 --> 00:00:01,000\nOops").is_err());
        assert!(parse_srt("1\nnot a timing line\nText").is_err());
        assert!(parse_srt("1\n00:00:01,000 --> 00:00:02,000\n").is_err());
    }
}
