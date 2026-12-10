//! The encoded replay ring.
//!
//! FFmpeg writes fragmented MP4 (`-movflags +frag_keyframe+empty_moov+default_base_moof`) to
//! stdout. This module splits that stream into the init segment (`ftyp` + `moov`) and complete
//! `moof` + `mdat` fragments. Each fragment is kept whole, with its decode time and video
//! duration read from the movie boxes; the ring trims from the front by duration and bytes.
//!
//! This is deliberately a byte-for-byte container ring, not a decoded-frame buffer. Save writes
//! the init segment plus the selected fragments, then `encoder::remux_and_probe` produces the
//! final fast-start file.

use anyhow::{Result, bail};
use std::collections::{HashMap, VecDeque};

/// One complete fragmented-MP4 media fragment.
#[derive(Debug)]
struct Fragment {
    bytes: Vec<u8>,
    start_seconds: f64,
    duration_seconds: f64,
    keyframe: bool,
}

/// Recent encoded history, bounded by duration and bytes.
#[derive(Debug)]
pub(super) struct Ring {
    init: Vec<u8>,
    fragments: VecDeque<Fragment>,
    max_seconds: f64,
    max_bytes: usize,
    total_bytes: usize,
}

impl Ring {
    pub(super) fn new(max_seconds: u32, max_bytes: usize) -> Self {
        Self {
            init: Vec::new(),
            fragments: VecDeque::new(),
            max_seconds: max_seconds as f64,
            max_bytes: max_bytes.max(1),
            total_bytes: 0,
        }
    }

    fn set_init(&mut self, init: Vec<u8>) {
        self.init = init;
    }

    fn push(&mut self, fragment: Fragment) {
        self.total_bytes += fragment.bytes.len();
        self.fragments.push_back(fragment);
        self.trim();
    }

    fn trim(&mut self) {
        while self.fragments.len() > 1 && self.retained_seconds() > self.max_seconds {
            self.remove_front();
        }
        while self.fragments.len() > 1 && self.total_bytes > self.max_bytes {
            self.remove_front();
        }
    }

    fn remove_front(&mut self) {
        if let Some(fragment) = self.fragments.pop_front() {
            self.total_bytes = self.total_bytes.saturating_sub(fragment.bytes.len());
        }
    }

    /// Refines the duration estimate of the newest Matroska cluster once the next cluster's
    /// timestamp arrives. The last cluster initially carries the cluster-time-limit estimate.
    fn adjust_last_duration(&mut self, duration_seconds: f64) {
        if let Some(fragment) = self.fragments.back_mut() {
            fragment.duration_seconds = duration_seconds.max(0.01);
            self.trim();
        }
    }

    pub(super) fn retained_seconds(&self) -> f64 {
        self.fragments.iter().map(|fragment| fragment.duration_seconds).sum()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.fragments.is_empty()
    }

    /// Builds a playable fragmented-MP4 candidate from the newest complete fragments.
    /// Returns `None` while the ring has no complete fragment.
    pub(super) fn snapshot(&self, seconds: Option<u64>) -> Option<Vec<u8>> {
        if self.fragments.is_empty() || self.init.is_empty() {
            return None;
        }
        let wanted = seconds.map(|value| value as f64).unwrap_or(self.max_seconds);
        let mut selected = Vec::new();
        let mut accumulated = 0.0;
        for fragment in self.fragments.iter().rev() {
            selected.push(fragment);
            accumulated += fragment.duration_seconds;
            if accumulated >= wanted {
                break;
            }
        }
        selected.reverse();

        // A fragment produced by `frag_keyframe` starts at a keyframe. If the first selected
        // fragment somehow does not, include the previous one rather than writing a file that
        // cannot be decoded from its first frame.
        if selected.first().is_some_and(|fragment| !fragment.keyframe) {
            let first = selected[0];
            if let Some(index) =
                self.fragments.iter().position(|fragment| std::ptr::eq(fragment, first))
                && index > 0
                && let Some(previous) = self.fragments.get(index - 1)
            {
                selected.insert(0, previous);
            }
        }

        let mut output = self.init.clone();
        for fragment in selected {
            output.extend_from_slice(&fragment.bytes);
        }
        Some(output)
    }
}

/// The container FFmpeg writes to stdout for the ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Container {
    Fmp4,
    Matroska,
}

impl Container {
    pub(super) fn ffmpeg_format(self) -> &'static str {
        match self {
            Self::Fmp4 => "mp4",
            Self::Matroska => "matroska",
        }
    }
}

/// A parser selected by the video codec/container.
pub(super) enum Parser {
    Mp4(Mp4Parser),
    Matroska(MatroskaParser),
}

impl Parser {
    pub(super) fn new(container: Container) -> Self {
        match container {
            Container::Fmp4 => Self::Mp4(Mp4Parser::new()),
            Container::Matroska => Self::Matroska(MatroskaParser::new()),
        }
    }

    pub(super) fn push(&mut self, data: &[u8], ring: &mut Ring) {
        match self {
            Self::Mp4(parser) => parser.push(data, ring),
            Self::Matroska(parser) => parser.push(data, ring),
        }
    }
}

/// Incremental parser for FFmpeg's fragmented MP4 stdout.
pub(super) struct Mp4Parser {
    buffer: Vec<u8>,
    init: Vec<u8>,
    tracks: HashMap<u32, Track>,
    pending: Option<Pending>,
}

#[derive(Clone, Copy, Debug)]
struct Track {
    timescale: u32,
    video: bool,
}

#[derive(Debug)]
struct Pending {
    bytes: Vec<u8>,
    start_seconds: f64,
    duration_seconds: f64,
    keyframe: bool,
}

impl Mp4Parser {
    fn new() -> Self {
        Self { buffer: Vec::new(), init: Vec::new(), tracks: HashMap::new(), pending: None }
    }

    fn push(&mut self, data: &[u8], ring: &mut Ring) {
        self.buffer.extend_from_slice(data);
        while let Some(header) = top_box_header(&self.buffer) {
            if header.size > self.buffer.len() {
                break;
            }
            let bytes: Vec<u8> = self.buffer.drain(..header.size).collect();
            let kind = header.kind;
            let payload = &bytes[header.header_len..];
            match &kind {
                b"ftyp" => {
                    self.init.extend_from_slice(&bytes);
                    ring.set_init(self.init.clone());
                }
                b"moov" => {
                    self.parse_moov(payload);
                    self.init.extend_from_slice(&bytes);
                    ring.set_init(self.init.clone());
                }
                b"moof" => {
                    // A previous moof without an mdat is truncated; discard it rather than
                    // producing a fragment that cannot be demuxed.
                    self.pending = Some(Pending {
                        bytes: bytes.clone(),
                        start_seconds: 0.0,
                        duration_seconds: 0.0,
                        keyframe: false,
                    });
                    if let Some(pending) = self.pending.as_mut() {
                        let (start, duration, keyframe) = parse_moof(payload, &self.tracks);
                        pending.start_seconds = start;
                        pending.duration_seconds = duration;
                        pending.keyframe = keyframe;
                    }
                }
                b"mdat" => {
                    if let Some(mut pending) = self.pending.take() {
                        pending.bytes.extend_from_slice(&bytes);
                        ring.push(Fragment {
                            bytes: pending.bytes,
                            start_seconds: pending.start_seconds,
                            duration_seconds: pending.duration_seconds,
                            keyframe: pending.keyframe,
                        });
                    }
                }
                b"styp" | b"sidx" | b"free" => {
                    if let Some(pending) = self.pending.as_mut() {
                        pending.bytes.extend_from_slice(&bytes);
                    }
                }
                _ => {
                    if let Some(pending) = self.pending.as_mut() {
                        pending.bytes.extend_from_slice(&bytes);
                    }
                }
            }
        }
    }

    fn parse_moov(&mut self, payload: &[u8]) {
        for_each_box(payload, |kind, body| {
            if kind == b"trak"
                && let Some((id, timescale, video)) = parse_trak(body)
            {
                self.tracks.insert(id, Track { timescale, video });
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MatroskaState {
    Ebml,
    Segment,
    Children,
}

/// Incremental parser for FFmpeg's Matroska/WebM stdout. It keeps the EBML header, Segment
/// header and tracks as the init bytes, then stores complete Clusters. VP8/VP9 use this path
/// because MP4 is not a valid container for them; AAC audio is valid in Matroska.
pub(super) struct MatroskaParser {
    buffer: Vec<u8>,
    init: Vec<u8>,
    state: MatroskaState,
    timecode_scale: u64,
    last_cluster_start: Option<f64>,
    seen_cluster: bool,
}

impl MatroskaParser {
    fn new() -> Self {
        Self {
            buffer: Vec::new(),
            init: Vec::new(),
            state: MatroskaState::Ebml,
            timecode_scale: 1_000_000,
            last_cluster_start: None,
            seen_cluster: false,
        }
    }

    fn push(&mut self, data: &[u8], ring: &mut Ring) {
        self.buffer.extend_from_slice(data);
        while let Some(element) = read_ebml_element(&self.buffer) {
            match self.state {
                MatroskaState::Ebml => {
                    let Some(total) = element.total else {
                        break;
                    };
                    if total > self.buffer.len() {
                        break;
                    }
                    if element.id != 0x1a45dfa3 {
                        break;
                    }
                    let bytes: Vec<u8> = self.buffer.drain(..total).collect();
                    self.init.extend_from_slice(&bytes);
                    self.state = MatroskaState::Segment;
                }
                MatroskaState::Segment => {
                    if element.id != 0x18538067 || element.header_len > self.buffer.len() {
                        break;
                    }
                    let header: Vec<u8> = self.buffer.drain(..element.header_len).collect();
                    self.init.extend_from_slice(&header);
                    self.state = MatroskaState::Children;
                }
                MatroskaState::Children => {
                    let Some(total) = element.total else {
                        // FFmpeg's streaming Matroska output has known cluster sizes. Unknown
                        // sizes cannot be safely split in memory, so stop rather than corrupt.
                        break;
                    };
                    if total > self.buffer.len() {
                        break;
                    }
                    let bytes: Vec<u8> = self.buffer.drain(..total).collect();
                    if element.id == 0x1f43b675 {
                        let (start, keyframe) = parse_matroska_cluster(
                            &bytes[element.header_len..],
                            self.timecode_scale,
                        );
                        if let Some(previous) = self.last_cluster_start {
                            ring.adjust_last_duration((start - previous).max(0.01));
                        }
                        ring.push(Fragment {
                            bytes,
                            start_seconds: start,
                            duration_seconds: 2.0,
                            keyframe,
                        });
                        self.last_cluster_start = Some(start);
                        self.seen_cluster = true;
                    } else if !self.seen_cluster {
                        if element.id == 0x1549a966
                            && let Some(scale) = parse_timecode_scale(&bytes[element.header_len..])
                        {
                            self.timecode_scale = scale;
                        }
                        self.init.extend_from_slice(&bytes);
                    }
                    // Cues/Tags after the clusters cannot be appended to the init prefix.
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct EbmlElement {
    id: u32,
    header_len: usize,
    total: Option<usize>,
}

fn read_ebml_element(data: &[u8]) -> Option<EbmlElement> {
    let (id, id_len) = read_ebml_id(data)?;
    let (size, size_len, unknown) = read_ebml_size(data.get(id_len..)?)?;
    let header_len = id_len.checked_add(size_len)?;
    let total =
        if unknown { None } else { Some(header_len.checked_add(usize::try_from(size).ok()?)?) };
    Some(EbmlElement { id, header_len, total })
}

fn read_ebml_id(data: &[u8]) -> Option<(u32, usize)> {
    let first = *data.first()?;
    let len = if first & 0x80 != 0 {
        1
    } else if first & 0x40 != 0 {
        2
    } else if first & 0x20 != 0 {
        3
    } else if first & 0x10 != 0 {
        4
    } else {
        return None;
    };
    if data.len() < len {
        return None;
    }
    let mut id = 0u32;
    for byte in &data[..len] {
        id = (id << 8) | u32::from(*byte);
    }
    Some((id, len))
}

fn read_ebml_size(data: &[u8]) -> Option<(u64, usize, bool)> {
    let first = *data.first()?;
    let mut mask = 0x80u8;
    let mut len = 1usize;
    while len <= 8 && first & mask == 0 {
        mask >>= 1;
        len += 1;
    }
    if len > 8 || data.len() < len {
        return None;
    }
    let mut value = u64::from(first & (mask - 1));
    for byte in &data[1..len] {
        value = (value << 8) | u64::from(*byte);
    }
    let all_ones = value == (1u64 << (7 * len)) - 1;
    Some((value, len, all_ones))
}

fn read_ebml_uint(data: &[u8]) -> u64 {
    data.iter().fold(0u64, |value, byte| (value << 8) | u64::from(*byte))
}

fn parse_timecode_scale(info: &[u8]) -> Option<u64> {
    let mut offset = 0;
    while let Some(element) = read_ebml_element(info.get(offset..)?) {
        let total = element.total?;
        if offset + total > info.len() {
            return None;
        }
        if element.id == 0x2ad7b1 {
            return Some(read_ebml_uint(&info[offset + element.header_len..offset + total]));
        }
        offset += total;
    }
    None
}

fn parse_matroska_cluster(cluster: &[u8], timecode_scale: u64) -> (f64, bool) {
    let mut timecode = 0u64;
    let mut keyframe = true;
    let mut offset = 0;
    while let Some(element) = read_ebml_element(cluster.get(offset..).unwrap_or_default()) {
        let Some(total) = element.total else {
            break;
        };
        if offset + total > cluster.len() {
            break;
        }
        let body = &cluster[offset + element.header_len..offset + total];
        match element.id {
            0xe7 => timecode = read_ebml_uint(body),
            0xa3 => {
                if let Some(flags) = simple_block_flags(body) {
                    keyframe = flags & 0x80 != 0;
                }
                break;
            }
            0xa0 => {
                if let Some(flags) = block_group_flags(body) {
                    keyframe = flags & 0x80 != 0;
                }
                break;
            }
            _ => {}
        }
        offset += total;
    }
    (timecode as f64 * timecode_scale as f64 / 1_000_000_000.0, keyframe)
}

fn simple_block_flags(block: &[u8]) -> Option<u8> {
    let (_, track_len, _) = read_ebml_size(block)?;
    block.get(track_len + 2).copied()
}

fn block_group_flags(group: &[u8]) -> Option<u8> {
    let mut offset = 0;
    while let Some(element) = read_ebml_element(group.get(offset..)?) {
        let total = element.total?;
        if offset + total > group.len() {
            return None;
        }
        if element.id == 0xa1 {
            return simple_block_flags(&group[offset + element.header_len..offset + total]);
        }
        offset += total;
    }
    None
}

struct BoxHeader {
    size: usize,
    header_len: usize,
    kind: [u8; 4],
}

fn top_box_header(data: &[u8]) -> Option<BoxHeader> {
    if data.len() < 8 {
        return None;
    }
    let short = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
    let kind = [data[4], data[5], data[6], data[7]];
    let (size, header_len) = match short {
        0 => return None,
        1 => {
            if data.len() < 16 {
                return None;
            }
            let large = u64::from_be_bytes([
                data[8], data[9], data[10], data[11], data[12], data[13], data[14], data[15],
            ]);
            (usize::try_from(large).ok()?, 16)
        }
        value => (value, 8),
    };
    if size < header_len {
        return None;
    }
    Some(BoxHeader { size, header_len, kind })
}

fn for_each_box(mut data: &[u8], mut visit: impl FnMut(&[u8; 4], &[u8])) {
    while data.len() >= 8 {
        let short = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let kind = [data[4], data[5], data[6], data[7]];
        let (size, header_len) = match short {
            0 => break,
            1 => {
                if data.len() < 16 {
                    break;
                }
                let large = u64::from_be_bytes([
                    data[8], data[9], data[10], data[11], data[12], data[13], data[14], data[15],
                ]);
                let Ok(size) = usize::try_from(large) else {
                    break;
                };
                (size, 16)
            }
            value => (value, 8),
        };
        if size < header_len || size > data.len() {
            break;
        }
        visit(&kind, &data[header_len..size]);
        data = &data[size..];
    }
}

fn parse_trak(data: &[u8]) -> Option<(u32, u32, bool)> {
    let mut track_id = None;
    let mut timescale = None;
    let mut video = false;
    for_each_box(data, |kind, body| match kind {
        b"tkhd" => track_id = read_tkhd_id(body),
        b"mdia" => for_each_box(body, |kind, body| match kind {
            b"mdhd" => timescale = read_mdhd_timescale(body),
            b"hdlr" => video = body.get(8..12) == Some(b"vide"),
            _ => {}
        }),
        _ => {}
    });
    Some((track_id?, timescale?, video))
}

fn read_tkhd_id(data: &[u8]) -> Option<u32> {
    let version = *data.first()?;
    let offset = if version == 1 { 20 } else { 12 };
    read_u32(data, offset)
}

fn read_mdhd_timescale(data: &[u8]) -> Option<u32> {
    let version = *data.first()?;
    let offset = if version == 1 { 20 } else { 12 };
    read_u32(data, offset)
}

/// Returns `(start_seconds, duration_seconds, keyframe)` for the fragment's video track,
/// falling back to the longest track when the init segment did not identify one.
fn parse_moof(data: &[u8], tracks: &HashMap<u32, Track>) -> (f64, f64, bool) {
    let mut best: Option<(f64, f64, bool, bool)> = None; // start, duration, keyframe, is_video
    for_each_box(data, |kind, body| {
        if kind != b"traf" {
            return;
        }
        let Some((track_id, default_duration)) = parse_tfhd(body) else {
            return;
        };
        let base = parse_tfdt(body).unwrap_or(0);
        let (samples, keyframe) = parse_trun(body, default_duration);
        let Some(track) = tracks.get(&track_id) else {
            return;
        };
        let timescale = track.timescale.max(1) as f64;
        let start = base as f64 / timescale;
        let duration = samples as f64 / timescale;
        let candidate = (start, duration, keyframe, track.video);
        let replace = match best {
            None => true,
            Some((_, _, _, is_video)) => candidate.3 && !is_video,
        };
        if replace {
            best = Some(candidate);
        }
    });
    match best {
        Some((start, duration, keyframe, _)) => (start, duration, keyframe),
        None => (0.0, 0.0, true),
    }
}

fn parse_tfhd(data: &[u8]) -> Option<(u32, u32)> {
    let flags = read_u32(data, 0)? & 0x00ff_ffff;
    let track_id = read_u32(data, 4)?;
    let mut offset = 8;
    if flags & 0x000001 != 0 {
        offset += 8;
    }
    if flags & 0x000002 != 0 {
        offset += 4;
    }
    let default_duration = if flags & 0x000008 != 0 {
        let value = read_u32(data, offset)?;
        offset += 4;
        value
    } else {
        0
    };
    let _ = offset;
    Some((track_id, default_duration))
}

fn parse_tfdt(data: &[u8]) -> Option<u64> {
    let version = *data.first()?;
    if version == 1 { read_u64(data, 4) } else { read_u32(data, 4).map(u64::from) }
}

/// Returns `(total_sample_duration, keyframe)` for the first track fragment run.
fn parse_trun(data: &[u8], default_duration: u32) -> (u64, bool) {
    let mut total = 0u64;
    let mut keyframe = true;
    for_each_box(data, |kind, body| {
        if kind != b"trun" {
            return;
        }
        let Some(flags) = read_u32(body, 0).map(|value| value & 0x00ff_ffff) else {
            return;
        };
        let Some(sample_count) = read_u32(body, 4) else {
            return;
        };
        if sample_count == 0 {
            return;
        }
        let mut offset = 8;
        if flags & 0x000001 != 0 {
            offset += 4;
        }
        let first_flags = if flags & 0x000004 != 0 {
            let value = read_u32(body, offset);
            offset += 4;
            value
        } else {
            None
        };
        for sample in 0..sample_count {
            let duration = if flags & 0x000100 != 0 {
                let value = read_u32(body, offset).unwrap_or(default_duration);
                offset += 4;
                value
            } else {
                default_duration
            };
            total += u64::from(duration);
            if flags & 0x000200 != 0 {
                offset += 4;
            }
            let sample_flags = if flags & 0x000400 != 0 {
                let value = read_u32(body, offset);
                offset += 4;
                value
            } else {
                None
            };
            if sample == 0 {
                keyframe =
                    first_flags.or(sample_flags).is_none_or(|value| value & 0x0001_0000 == 0);
            }
            if flags & 0x000800 != 0 {
                offset += 4;
            }
        }
    });
    (total, keyframe)
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64(data: &[u8], offset: usize) -> Option<u64> {
    let bytes = data.get(offset..offset + 8)?;
    Some(u64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

/// Checks that a candidate is structurally ready to write. The full probe happens in
/// `encoder::remux_and_probe`.
pub(super) fn validate_candidate(candidate: &[u8], _expected_tracks: usize) -> Result<()> {
    if candidate.len() < 16 {
        bail!("The replay buffer has no complete encoded fragment yet");
    }
    Ok(())
}
