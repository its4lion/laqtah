//! Timeline exports: kept spans, text and graphic overlays, original audio, preset options.
//!
//! One FFmpeg filter graph writes the complete edit in a single pass. The graph builder is a
//! pure function so the exact filter text can be unit tested without running FFmpeg.

use super::*;
use laqtah_contract::{
    CaptionCue, CaptionStyle, ExportFormat, ExportFps, ExportOptions, ExportPreset,
    ExportResolution, GraphicKind, GraphicOverlay, MediaInfo, ShapeKind, TextFont, TextOverlay,
};
use std::collections::HashMap;
use std::ffi::OsString;

const EXPORT_SAMPLE_RATE: u32 = 48_000;

/// Whether an edit is a simple single-track trim with no overlays that stream copy can handle.
fn fast_eligible(model: &EditModel) -> bool {
    let spans = model.spans();
    let span = spans.first();
    model.sources.is_empty()
        && spans.len() == 1
        && span.is_some_and(|span| {
            span.source == 0
                && span.gap_before <= 1e-9
                && span.transition == laqtah_contract::TransitionKind::None
                && !span.reverse
                && (span.speed - 1.0).abs() < 1e-9
                && span.transform.is_identity()
                && (span.volume - 1.0).abs() < 1e-5
                && span.fade_in <= 1e-4
                && span.fade_out <= 1e-4
        })
        && model.texts.is_empty()
        && model.graphics.is_empty()
        && model.captions.is_empty()
        && model.markers.is_empty()
        && model.settings.fade_in <= 0.01
        && model.settings.fade_out <= 0.01
        && model.settings.colour.is_neutral()
        && model.settings.aspect == laqtah_contract::FrameAspect::Original
        && !model.audio_detached
        && model.audio_clips.is_empty()
        && model.tracks.iter().all(|track| {
            !track.muted
                && (track.volume - 1.0).abs() < 1e-5
                && !track.mono
                && track.keyframes.is_empty()
        })
}

/// Name of the font file copied into the export's work folder for a text overlay.
fn font_file_name(font: TextFont, weight: u32) -> String {
    let family = match font {
        TextFont::Sans => "sans",
        TextFont::Serif => "serif",
        TextFont::Mono => "mono",
    };
    let weight = if weight >= 650 { "bold" } else { "regular" };
    format!("font-{family}-{weight}.ttf")
}

/// Finds a system font file for a text font. Returns `None` when no matching file is present.
fn system_font(font: TextFont, weight: u32) -> Option<PathBuf> {
    let bold = weight >= 650;
    let candidates: &[&str] = match (font, bold) {
        (TextFont::Sans, false) => &[
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/liberation-sans/LiberationSans-Regular.ttf",
        ],
        (TextFont::Sans, true) => &[
            "/usr/share/fonts/noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
            "/usr/share/fonts/liberation-sans/LiberationSans-Bold.ttf",
        ],
        (TextFont::Serif, false) => &[
            "/usr/share/fonts/noto/NotoSerif-Regular.ttf",
            "/usr/share/fonts/TTF/DejaVuSerif.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSerif-Regular.ttf",
            "/usr/share/fonts/liberation-serif/LiberationSerif-Regular.ttf",
        ],
        (TextFont::Serif, true) => &[
            "/usr/share/fonts/noto/NotoSerif-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSerif-Bold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSerif-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSerif-Bold.ttf",
            "/usr/share/fonts/liberation-serif/LiberationSerif-Bold.ttf",
        ],
        (TextFont::Mono, false) => &[
            "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
            "/usr/share/fonts/liberation-mono/LiberationMono-Regular.ttf",
        ],
        (TextFont::Mono, true) => &[
            "/usr/share/fonts/noto/NotoSansMono-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono-Bold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationMono-Bold.ttf",
            "/usr/share/fonts/liberation-mono/LiberationMono-Bold.ttf",
        ],
    };
    if let Some(path) = candidates.iter().map(PathBuf::from).find(|path| path.is_file()) {
        return Some(path);
    }
    let family = match font {
        TextFont::Sans => "sans",
        TextFont::Serif => "serif",
        TextFont::Mono => "monospace",
    };
    let query = if bold { format!("{family}:weight=bold") } else { family.to_string() };
    let output = Command::new("fc-match").args(["-f", "%{file}", &query]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    path.is_file().then_some(path)
}

/// Copies every font a text overlay needs into the work folder. Returns an error naming the
/// missing font so the export reports what to install instead of failing inside FFmpeg.
fn prepare_fonts(model: &EditModel, work: &Path) -> Result<()> {
    let mut wanted: Vec<(TextFont, u32)> = Vec::new();
    for text in &model.texts {
        let key = (text.font, text.weight >= 650);
        if !wanted.iter().any(|(font, bold)| (*font, *bold >= 650) == key) {
            wanted.push((text.font, if text.weight >= 650 { 700 } else { 400 }));
        }
    }
    if model.graphics.iter().any(|graphic| graphic.kind == GraphicKind::Sticker)
        || !model.captions.is_empty()
    {
        let key = (TextFont::Sans, true);
        if !wanted.iter().any(|(font, bold)| (*font, *bold >= 650) == key) {
            wanted.push((TextFont::Sans, 700));
        }
    }
    for (font, weight) in wanted {
        let source = system_font(font, weight).with_context(|| {
            format!(
                "No {} font file found for text export. Install DejaVu, Liberation or Noto fonts.",
                font.label()
            )
        })?;
        let destination = work.join(font_file_name(font, weight));
        if !destination.is_file() {
            std::fs::copy(&source, &destination).with_context(|| {
                format!("Could not copy font {} for text export", source.display())
            })?;
        }
    }
    Ok(())
}

/// Output picture dimensions when an export resolution cap shrinks a larger source.
fn output_dimensions(info: &MediaInfo, resolution: ExportResolution) -> Result<Option<(u32, u32)>> {
    let video = info.video_streams().into_iter().next().context("No video stream")?;
    let width = video.width.unwrap_or(0);
    let height = video.height.unwrap_or(0);
    if width == 0 || height == 0 {
        return Ok(None);
    }
    let Some(max_side) = resolution.max_side() else {
        return Ok(None);
    };
    let longest = width.max(height);
    if longest <= max_side {
        return Ok(None);
    }
    let ratio = f64::from(max_side) / f64::from(longest);
    let even = |value: f64| -> u32 { (((value / 2.0).round() as u32).max(1)) * 2 };
    Ok(Some((even(f64::from(width) * ratio), even(f64::from(height) * ratio))))
}

/// One probed input clip available to a timeline export.
pub(crate) struct SourceMedia<'a> {
    pub info: &'a MediaInfo,
    /// Independent audio stream indices of this input (never combined mixes).
    pub audio_streams: &'a [u32],
}

fn even(value: f64) -> u32 {
    (((value.max(2.0) / 2.0).round() as u32).max(1)) * 2
}

/// Base picture size (after the optional resolution cap) and the final canvas after the
/// clip's frame aspect (portrait/square/landscape) is applied.
fn pixel_shape(
    model: &EditModel,
    info: &MediaInfo,
    output_dims: Option<(u32, u32)>,
) -> Result<((u32, u32), (u32, u32))> {
    let video = info.video_streams().into_iter().next().context("No video stream")?;
    let fallback_w = video.width.unwrap_or(0);
    let fallback_h = video.height.unwrap_or(0);
    let (base_w, base_h) = output_dims.unwrap_or((
        if fallback_w > 0 { even(f64::from(fallback_w)) } else { 1280 },
        if fallback_h > 0 { even(f64::from(fallback_h)) } else { 720 },
    ));
    let canvas = match model.settings.aspect {
        laqtah_contract::FrameAspect::Original => (base_w, base_h),
        laqtah_contract::FrameAspect::Landscape => (even(f64::from(base_h) * 16.0 / 9.0), base_h),
        laqtah_contract::FrameAspect::Portrait => (even(f64::from(base_h) * 9.0 / 16.0), base_h),
        laqtah_contract::FrameAspect::Square => (base_h, base_h),
    };
    Ok(((base_w, base_h), canvas))
}

fn transition_color(kind: laqtah_contract::TransitionKind) -> &'static str {
    match kind {
        laqtah_contract::TransitionKind::Fade => "black",
        laqtah_contract::TransitionKind::FadeWhite => "white",
        laqtah_contract::TransitionKind::None => "black",
    }
}

/// Pixel rectangle of a graphic overlay on the output canvas: width, height, left, top.
fn graphic_box(graphic: &GraphicOverlay, canvas_w: u32, canvas_h: u32) -> (u32, u32, u32, u32) {
    let w =
        even((f64::from(graphic.width) * f64::from(canvas_w)).round()).clamp(2, canvas_w.max(2));
    let h =
        even((f64::from(graphic.height) * f64::from(canvas_h)).round()).clamp(2, canvas_h.max(2));
    let x = ((f64::from(graphic.x) * f64::from(canvas_w)) - f64::from(w) / 2.0)
        .round()
        .clamp(0.0, f64::from(canvas_w.saturating_sub(w))) as u32;
    let y = ((f64::from(graphic.y) * f64::from(canvas_h)) - f64::from(h) / 2.0)
        .round()
        .clamp(0.0, f64::from(canvas_h.saturating_sub(h))) as u32;
    (w, h, x, y)
}

fn parse_hex(colour: &str) -> (u8, u8, u8) {
    let hex = colour.trim().trim_start_matches('#');
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        (
            u8::from_str_radix(&hex[0..2], 16).unwrap_or(255),
            u8::from_str_radix(&hex[2..4], 16).unwrap_or(255),
            u8::from_str_radix(&hex[4..6], 16).unwrap_or(255),
        )
    } else {
        (255, 255, 255)
    }
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgba)?;
    Ok(())
}

/// Rasterises a shape overlay into a transparent PNG. Shapes are antialiased with 2x2 samples.
fn draw_shape_png(
    path: &Path,
    width: u32,
    height: u32,
    colour: &str,
    shape: ShapeKind,
    radius: f32,
    opacity: f32,
) -> Result<()> {
    let (r, g, b) = parse_hex(colour);
    let base_alpha = (opacity.clamp(0.0, 1.0) * 255.0).round();
    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
    let half_w = f64::from(width) / 2.0;
    let half_h = f64::from(height) / 2.0;
    let radius_px = f64::from(radius.clamp(0.0, 0.5)) * f64::from(width.min(height));
    let inside = |px: f64, py: f64| -> bool {
        match shape {
            ShapeKind::Ellipse => {
                let nx = (px - half_w) / half_w;
                let ny = (py - half_h) / half_h;
                nx * nx + ny * ny <= 1.0
            }
            ShapeKind::Rectangle => {
                let qx = (px - half_w).abs() - (half_w - radius_px);
                let qy = (py - half_h).abs() - (half_h - radius_px);
                let outside = qx.max(0.0).hypot(qy.max(0.0));
                outside + qx.max(qy).min(0.0) - radius_px <= 0.0
            }
        }
    };
    for y in 0..height {
        for x in 0..width {
            let mut covered = 0u32;
            for (ox, oy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                if inside(f64::from(x) + ox, f64::from(y) + oy) {
                    covered += 1;
                }
            }
            if covered == 0 {
                continue;
            }
            let alpha = (base_alpha * covered as f32 / 4.0).round().clamp(0.0, 255.0) as u8;
            let offset = ((y * width + x) * 4) as usize;
            pixels[offset] = r;
            pixels[offset + 1] = g;
            pixels[offset + 2] = b;
            pixels[offset + 3] = alpha;
        }
    }
    write_png(path, width, height, &pixels)
}

/// Writes the PNG files for shape overlays into the export's work folder.
fn prepare_graphics(model: &EditModel, work: &Path, canvas: Option<(u32, u32)>) -> Result<()> {
    let Some((canvas_w, canvas_h)) = canvas else { return Ok(()) };
    for (index, graphic) in model.graphics.iter().enumerate() {
        if graphic.kind != GraphicKind::Shape {
            continue;
        }
        let (w, h, _, _) = graphic_box(graphic, canvas_w, canvas_h);
        let scale = (w.max(h) as f64 / 1920.0).max(1.0);
        let pixel_w = ((w as f64 / scale).round() as u32).max(2);
        let pixel_h = ((h as f64 / scale).round() as u32).max(2);
        draw_shape_png(
            &work.join(format!("shape-{index}.png")),
            pixel_w,
            pixel_h,
            &graphic.color,
            graphic.shape,
            graphic.radius,
            graphic.opacity,
        )?;
    }
    Ok(())
}

/// Volume and fade filters for one segment's or detached clip's audio over its played length.
fn segment_audio_filters(volume: f32, fade_in: f32, fade_out: f32, length: f64) -> String {
    let length = length.max(0.0);
    let mut filters = String::new();
    let volume = if volume.is_finite() { volume.clamp(0.0, 2.0) } else { 1.0 };
    if (volume - 1.0).abs() > 1e-4 {
        filters.push_str(&format!(",volume={volume:.3}"));
    }
    let fade_in = if fade_in.is_finite() { f64::from(fade_in).clamp(0.0, length) } else { 0.0 };
    if fade_in > 0.01 {
        filters.push_str(&format!(",afade=t=in:st=0:d={fade_in:.3}"));
    }
    let fade_out = if fade_out.is_finite() { f64::from(fade_out).clamp(0.0, length) } else { 0.0 };
    if fade_out > 0.01 {
        filters.push_str(&format!(
            ",afade=t=out:st={:.3}:d={fade_out:.3}",
            (length - fade_out).max(0.0)
        ));
    }
    filters
}

/// Piecewise-linear FFmpeg `volume` expression for a track's automation keys at absolute
/// timeline seconds. `t` inside the filter is local to the segment or detached clip.
fn keyframe_volume_expression(
    keys: &[laqtah_contract::AudioKeyframe],
    timeline_start: f64,
) -> Option<String> {
    let mut keys: Vec<_> =
        keys.iter().filter(|key| key.at.is_finite() && key.volume.is_finite()).copied().collect();
    if keys.is_empty() {
        return None;
    }
    keys.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
    let volume = |value: f32| value.clamp(0.0, 2.0);
    if keys.len() == 1 {
        return Some(format!("{:.4}", volume(keys[0].volume)));
    }
    let last = keys[keys.len() - 1];
    let mut expr = format!("{:.4}", volume(last.volume));
    for pair in keys.windows(2).rev() {
        let a = pair[0];
        let b = pair[1];
        let ta = a.at - timeline_start;
        let tb = b.at - timeline_start;
        let va = volume(a.volume);
        let vb = volume(b.volume);
        let lerp = if (b.at - a.at).abs() < 1e-9 {
            format!("{vb:.4}")
        } else {
            format!("({va:.4}+({vb:.4}-{va:.4})*(t-({ta:.4}))/({:.4}))", b.at - a.at)
        };
        expr = format!("if(lt(t,{tb:.4}),{lerp},{expr})");
    }
    let first = keys[0];
    let t0 = first.at - timeline_start;
    Some(format!("if(lt(t,{t0:.4}),{:.4},{expr})", volume(first.volume)))
}

/// Per-track mix filters: mono fold, base level and volume automation, at the track's absolute
/// timeline position.
pub(super) fn track_audio_filters(
    track: Option<&laqtah_contract::TrackEdit>,
    timeline_start: f64,
) -> String {
    let Some(track) = track else { return String::new() };
    let mut filters = String::new();
    if track.mono {
        filters.push_str(",pan=stereo|c0=0.5*c0+0.5*c1|c1=0.5*c0+0.5*c1");
    }
    let volume = if track.volume.is_finite() { track.volume.clamp(0.0, 2.0) } else { 1.0 };
    if (volume - 1.0).abs() > 1e-4 {
        filters.push_str(&format!(",volume={volume:.3}"));
    }
    if let Some(expression) = keyframe_volume_expression(&track.keyframes, timeline_start) {
        filters.push_str(&format!(",volume='{expression}':eval=frame"));
    }
    filters
}

/// FFmpeg atempo chain matching a speed multiplier, chaining factors to stay in atempo's range.
fn atempo_chain(speed: f64) -> String {
    let mut factor = speed.clamp(0.1, 8.0);
    let mut chain = String::new();
    let mut guard = 0;
    while factor > 2.0 && guard < 8 {
        chain.push_str(",atempo=2.000000");
        factor /= 2.0;
        guard += 1;
    }
    while factor < 0.5 && guard < 12 {
        chain.push_str(",atempo=0.500000");
        factor /= 0.5;
        guard += 1;
    }
    if (factor - 1.0).abs() > 1e-6 {
        chain.push_str(&format!(",atempo={factor:.6}"));
    }
    chain
}

/// Filters mapping one source span to timeline frames: trim, reverse, freeze and speed.
fn segment_video_source(span: &laqtah_contract::EditSegment) -> String {
    if span.is_freeze() {
        let length = span.length();
        let frame = if span.reverse { (span.end - 0.05).max(span.start) } else { span.start };
        let end = (frame + 0.05).min(span.end);
        return format!(
            "trim=start={frame:.9}:end={end:.9},setpts=PTS-STARTPTS,tpad=stop_mode=clone:stop_duration={length:.9},trim=duration={length:.9},setpts=PTS-STARTPTS"
        );
    }
    let mut chain = format!("trim=start={:.9}:end={:.9},setpts=PTS-STARTPTS", span.start, span.end);
    if span.reverse {
        chain.push_str(",reverse,setpts=PTS-STARTPTS");
    }
    if (span.speed - 1.0).abs() > 1e-9 {
        chain.push_str(&format!(",setpts=PTS/{:.6}", span.speed));
    }
    chain
}

/// Dip-to-colour transitions that touch one segment, as comma-prefixed FFmpeg filters.
fn segment_transition_fades(
    spans: &[laqtah_contract::EditSegment],
    index: usize,
    length: f64,
) -> String {
    let span = spans[index];
    let mut chain = String::new();
    let fade_in = laqtah_contract::transition_fade_in(spans, index);
    if fade_in > 0.02 && index > 0 {
        let previous = spans[index - 1];
        if previous.transition != laqtah_contract::TransitionKind::None {
            chain.push_str(&format!(
                ",fade=t=in:st=0:d={fade_in:.3}:color={}",
                transition_color(previous.transition)
            ));
        }
    }
    let fade_out = laqtah_contract::transition_fade_out(spans, index);
    if fade_out > 0.02 && span.transition != laqtah_contract::TransitionKind::None {
        chain.push_str(&format!(
            ",fade=t=out:st={:.3}:d={fade_out:.3}:color={}",
            (length - fade_out).max(0.0),
            transition_color(span.transition)
        ));
    }
    chain
}

/// The part of one segment's video chain after its input trim: letterbox into the base canvas
/// and apply the dip-to-colour transitions that touch this segment.
fn segment_video_tail(
    spans: &[laqtah_contract::EditSegment],
    index: usize,
    base_w: u32,
    base_h: u32,
) -> String {
    let length = spans[index].length();
    let mut chain = format!(
        ",scale={base_w}:{base_h}:force_original_aspect_ratio=decrease,pad={base_w}:{base_h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1,format=yuv420p"
    );
    chain.push_str(&segment_transition_fades(spans, index, length));
    chain
}

/// Builds one segment's video chain when at least one span carries a picture transform. The
/// span is fitted into the final canvas, its transform is applied over the frame background
/// (black or the blurred cover copy), and transition dips are applied to the composite. This
/// mirrors the preview's foreground-over-backdrop transform.
#[allow(clippy::too_many_arguments)]
fn segment_video_transformed(
    filter: &mut String,
    spans: &[laqtah_contract::EditSegment],
    index: usize,
    input: &str,
    canvas_w: u32,
    canvas_h: u32,
    forced_shape: bool,
    background_blur: bool,
) {
    let span = spans[index];
    let transform = span.transform;
    let length = span.length();
    let fades = segment_transition_fades(spans, index, length);
    let source = segment_video_source(&span);
    if transform.is_identity() && (!forced_shape || !background_blur) {
        filter.push_str(&format!(
            "{input}{source},scale={canvas_w}:{canvas_h}:force_original_aspect_ratio=decrease,pad={canvas_w}:{canvas_h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1,format=yuv420p{fades}[sv{index}];"
        ));
        return;
    }
    let out = format!("[sv{index}]");
    let background = if forced_shape && background_blur {
        format!(
            "[bg{index}]scale={canvas_w}:{canvas_h}:force_original_aspect_ratio=increase,crop={canvas_w}:{canvas_h},boxblur=20:2,format=yuv420p[bgfill{index}];"
        )
    } else {
        format!(
            "[bg{index}]scale={canvas_w}:{canvas_h}:force_original_aspect_ratio=increase,crop={canvas_w}:{canvas_h},drawbox=x=0:y=0:w=iw:h=ih:color=black:t=fill,setsar=1,format=yuv420p[bgfill{index}];"
        )
    };
    let scale = if transform.scale.is_finite() { transform.scale.clamp(0.1, 8.0) } else { 1.0 };
    let rotation =
        if transform.rotation.is_finite() { transform.rotation.to_radians() } else { 0.0 };
    let offset_x = if transform.offset_x.is_finite() { transform.offset_x } else { 0.0 };
    let offset_y = if transform.offset_y.is_finite() { transform.offset_y } else { 0.0 };
    let mut foreground = format!(
        "[fg{index}]format=rgba,scale={canvas_w}:{canvas_h}:force_original_aspect_ratio=decrease"
    );
    if (scale - 1.0).abs() > 1e-5 {
        foreground.push_str(&format!(",scale=iw*{scale:.6}:ih*{scale:.6}"));
    }
    if rotation.abs() > 1e-5 {
        foreground.push_str(&format!(
            ",rotate={rotation:.6}:ow=rotw({rotation:.6}):oh=roth({rotation:.6}):c=none"
        ));
    }
    foreground.push_str(&format!("[fgfill{index}];"));
    filter.push_str(&format!(
        "{input}{source},split=2[fg{index}][bg{index}];{background}{foreground}[bgfill{index}][fgfill{index}]overlay=x='(W-w)/2+({offset_x:.6})*W':y='(H-h)/2+({offset_y:.6})*H':shortest=1:format=auto,format=yuv420p,setsar=1{fades}{out};"
    ));
}

/// One drawtext filter for a sticker symbol, using the work folder's relative font names.
fn sticker_filter(graphic: &GraphicOverlay, index: usize, output_height: u32) -> String {
    let size =
        ((f64::from(graphic.height) * f64::from(output_height) * 0.9).round() as u32).max(12);
    let color = graphic.color.trim_start_matches('#');
    let font = font_file_name(TextFont::Sans, 700);
    let border = (size / 18).max(2);
    format!(
        "drawtext=fontfile={font}:textfile=sticker-{index}.txt:expansion=none:fontsize={size}:fontcolor=0x{color}@{:.3}:borderw={border}:bordercolor=black@0.55:x='(w*{:.5})-(text_w/2)':y='(h*{:.5})-(text_h/2)':enable='between(t,{:.3},{:.3})'",
        graphic.opacity.clamp(0.0, 1.0),
        graphic.x,
        graphic.y,
        graphic.start,
        graphic.end
    )
}

/// One drawtext filter for a caption cue using the clip's caption style.
fn caption_filter(
    cue: &CaptionCue,
    index: usize,
    output_height: u32,
    style: CaptionStyle,
) -> String {
    let (size_fraction, color, box_color, border_factor, margin_fraction, left_aligned) =
        match style {
            CaptionStyle::Classic => (0.052, "white", Some("black@0.58"), 0.3, 0.05, false),
            CaptionStyle::Boxed => (0.050, "white", Some("black@0.86"), 0.45, 0.055, false),
            CaptionStyle::Bold => (0.068, "0xffd166", Some("black@0.42"), 0.20, 0.055, false),
            CaptionStyle::LowerThird => (0.045, "white", Some("black@0.68"), 0.30, 0.08, true),
            CaptionStyle::Minimal => (0.042, "white", None, 0.0, 0.045, false),
            CaptionStyle::Highlight => {
                (0.056, "0x14151a", Some("0xffd166@0.95"), 0.0, 0.055, false)
            }
        };
    let size = ((size_fraction * f64::from(output_height)).round() as u32).max(14);
    let margin = ((margin_fraction * f64::from(output_height)).round() as u32).max(10);
    let border = ((size as f32 * border_factor).round() as u32).max(2);
    let font = font_file_name(TextFont::Sans, 700);
    let mut filter = format!(
        "drawtext=fontfile={font}:textfile=caption-{index}.txt:expansion=none:fontsize={size}:fontcolor={color}"
    );
    if let Some(box_color) = box_color {
        let width = (border as f32 * 0.9).round().max(2.0) as u32;
        filter.push_str(&format!(":box=1:boxcolor={box_color}:boxborderw={width}"));
    }
    if matches!(style, CaptionStyle::Bold) {
        filter.push_str(&format!(":borderw={}:bordercolor=black@0.72", (size / 16).max(2)));
    }
    let x = if left_aligned { "w*0.06".to_string() } else { "(w-text_w)/2".to_string() };
    filter.push_str(&format!(
        ":x={x}:y=h-text_h-{margin}:enable='between(t,{:.3},{:.3})'",
        cue.start, cue.end
    ));
    filter
}

fn append_video_chain(
    filter: &mut String,
    model: &EditModel,
    sources: &[SourceMedia<'_>],
    output_dims: Option<(u32, u32)>,
    graphic_inputs: &[Option<usize>],
    output_fps: Option<u32>,
) -> Result<u32> {
    let spans = model.spans();
    if spans.is_empty() {
        bail!("The edit has no kept spans");
    }
    if sources.is_empty() {
        bail!("The edit has no source media");
    }
    for span in &spans {
        if usize::from(span.source) >= sources.len() {
            bail!("The edit references an unknown source clip");
        }
    }
    let ((base_w, base_h), (canvas_w, canvas_h)) =
        pixel_shape(model, sources[0].info, output_dims)?;
    let video_total = model.video_duration();
    let total = model.duration();
    let trailing_black = (total - video_total).max(0.0);
    let transformed = spans.iter().any(|span| !span.transform.is_identity());
    let forced_shape = (canvas_w, canvas_h) != (base_w, base_h);
    let (gap_w, gap_h) = if transformed { (canvas_w, canvas_h) } else { (base_w, base_h) };
    let gap_fps = output_fps.unwrap_or_else(|| {
        sources[0]
            .info
            .video_streams()
            .first()
            .and_then(|stream| stream.avg_frame_rate.as_deref())
            .and_then(|rate| {
                let (num, den) = rate.split_once('/').unwrap_or((rate, "1"));
                let num: f64 = num.parse().ok()?;
                let den: f64 = den.parse().ok()?;
                (den > 0.0 && num > 0.0).then(|| (num / den).round() as u32)
            })
            .unwrap_or(30)
            .clamp(1, 240)
    });

    // Group segments per input so each input video stream is unpacked with one split.
    let mut uses: Vec<Vec<usize>> = vec![Vec::new(); sources.len()];
    for (index, span) in spans.iter().enumerate() {
        uses[usize::from(span.source)].push(index);
    }
    for (source, segments) in uses.iter().enumerate() {
        if segments.is_empty() {
            continue;
        }
        if segments.len() == 1 {
            let index = segments[0];
            if transformed {
                segment_video_transformed(
                    filter,
                    &spans,
                    index,
                    &format!("[{source}:v:0]"),
                    canvas_w,
                    canvas_h,
                    forced_shape,
                    model.settings.background_blur,
                );
            } else {
                let span = spans[index];
                filter.push_str(&format!(
                    "[{source}:v:0]{}{}[sv{index}];",
                    segment_video_source(&span),
                    segment_video_tail(&spans, index, base_w, base_h)
                ));
            }
        } else {
            let outs: String =
                (0..segments.len()).map(|part| format!("[vsrc{source}_{part}]")).collect();
            filter.push_str(&format!("[{source}:v:0]split={}{};", segments.len(), outs));
            for (part, &index) in segments.iter().enumerate() {
                if transformed {
                    segment_video_transformed(
                        filter,
                        &spans,
                        index,
                        &format!("[vsrc{source}_{part}]"),
                        canvas_w,
                        canvas_h,
                        forced_shape,
                        model.settings.background_blur,
                    );
                } else {
                    let span = spans[index];
                    filter.push_str(&format!(
                        "[vsrc{source}_{part}]{}{}[sv{index}];",
                        segment_video_source(&span),
                        segment_video_tail(&spans, index, base_w, base_h)
                    ));
                }
            }
        }
    }
    let mut labels = String::new();
    let mut count = 0usize;
    for (index, span) in spans.iter().enumerate() {
        if span.gap_before > 0.001 {
            filter.push_str(&format!(
                "color=c=black:s={gap_w}x{gap_h}:r={gap_fps}:d={:.9},setsar=1,format=yuv420p[gapv{index}];",
                span.gap_before
            ));
            labels.push_str(&format!("[gapv{index}]"));
            count += 1;
        }
        labels.push_str(&format!("[sv{index}]"));
        count += 1;
    }
    if trailing_black > 0.001 {
        filter.push_str(&format!(
            "color=c=black:s={gap_w}x{gap_h}:r={gap_fps}:d={trailing_black:.9},setsar=1,format=yuv420p[gapvtail];"
        ));
        labels.push_str("[gapvtail]");
        count += 1;
    }
    filter.push_str(&format!("{labels}concat=n={count}:v=1:a=0[vcat];"));

    // Frame aspect: crop/fit the picture into the new canvas, with either black bars or a
    // blurred copy of the same picture filling the bars. Transformed spans already compose on
    // the final canvas per span.
    let mut current = "[vcat]".to_string();
    if !transformed && (canvas_w, canvas_h) != (base_w, base_h) {
        if model.settings.background_blur {
            filter.push_str(&format!(
                "[vcat]split[bg0][fg0];[bg0]scale={canvas_w}:{canvas_h}:force_original_aspect_ratio=increase,crop={canvas_w}:{canvas_h},boxblur=20:2[bgb];[fg0]scale={canvas_w}:{canvas_h}:force_original_aspect_ratio=decrease[fgs];[bgb][fgs]overlay=(W-w)/2:(H-h)/2,setsar=1[vasp];"
            ));
        } else {
            filter.push_str(&format!(
                "[vcat]scale={canvas_w}:{canvas_h}:force_original_aspect_ratio=decrease,pad={canvas_w}:{canvas_h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1[vasp];"
            ));
        }
        current = "[vasp]".to_string();
    }

    if !model.settings.colour.is_neutral() {
        let colour = model.settings.colour;
        filter.push_str(&format!(
            "{current}eq=brightness={:.3}:contrast={:.3}:saturation={:.3},format=yuv420p[vc];",
            colour.brightness.clamp(-1.0, 1.0),
            1.0 + colour.contrast.clamp(-1.0, 1.0),
            colour.saturation.clamp(0.0, 2.0)
        ));
        current = "[vc]".to_string();
    }

    // Blur boxes blur the underlying picture region and place it back in the same spot.
    for (index, graphic) in model.graphics.iter().enumerate() {
        if graphic.kind != GraphicKind::BlurBox {
            continue;
        }
        let (w, h, x, y) = graphic_box(graphic, canvas_w, canvas_h);
        let max_blur = (w.min(h) / 2).saturating_sub(1).max(1);
        let blur = (graphic.blur.round() as u32).clamp(1, max_blur);
        filter.push_str(&format!(
            "{current}split[bga{index}][bgb{index}];[bgb{index}]crop={w}:{h}:{x}:{y},boxblur={blur}:2[bgb{index}b];[bga{index}][bgb{index}b]overlay={x}:{y}:enable='between(t,{:.3},{:.3})'[vb{index}];",
            graphic.start, graphic.end
        ));
        current = format!("[vb{index}]");
    }

    // Image and shape overlays are additional looped inputs overlaid on the picture.
    for (index, graphic) in model.graphics.iter().enumerate() {
        if !matches!(graphic.kind, GraphicKind::Image | GraphicKind::Shape) {
            continue;
        }
        let Some(input) = graphic_inputs.get(index).copied().flatten() else {
            bail!("The export is missing a prepared graphic overlay");
        };
        let (w, h, x, y) = graphic_box(graphic, canvas_w, canvas_h);
        let scale = if graphic.kind == GraphicKind::Shape {
            format!("scale={w}:{h}")
        } else {
            format!("scale={w}:{h}:force_original_aspect_ratio=decrease")
        };
        let opacity = graphic.opacity.clamp(0.0, 1.0);
        // Shape PNGs already bake their opacity into their alpha channel.
        let alpha = if opacity < 0.999 && graphic.kind != GraphicKind::Shape {
            format!(",colorchannelmixer=aa={opacity:.3}")
        } else {
            String::new()
        };
        filter.push_str(&format!("[{input}:v:0]{scale},format=rgba{alpha}[ov{index}];"));
        let position = if graphic.kind == GraphicKind::Shape {
            format!("x={x}:y={y}")
        } else {
            format!("x='{x}+({w}-overlay_w)/2':y='{y}+({h}-overlay_h)/2'")
        };
        filter.push_str(&format!(
            "{current}[ov{index}]overlay={position}:enable='between(t,{:.3},{:.3})'[vo{index}];",
            graphic.start, graphic.end
        ));
        current = format!("[vo{index}]");
    }

    // Stickers, text overlays and captions are drawtext filters applied in that order.
    let mut draw_filters: Vec<String> = Vec::new();
    for (index, graphic) in model.graphics.iter().enumerate() {
        if graphic.kind == GraphicKind::Sticker {
            draw_filters.push(sticker_filter(graphic, index, canvas_h));
        }
    }
    for (index, text) in model.texts.iter().enumerate() {
        draw_filters.push(drawtext_filter(text, index, canvas_h));
    }
    for (index, cue) in model.captions.iter().enumerate() {
        draw_filters.push(caption_filter(cue, index, canvas_h, model.settings.caption_style));
    }
    if !draw_filters.is_empty() {
        filter.push_str(&format!("{current}{},format=yuv420p[vdraw];", draw_filters.join(",")));
        current = "[vdraw]".to_string();
    }

    let mut fades: Vec<String> = Vec::new();
    let fade_in = f64::from(model.settings.fade_in);
    if fade_in > 0.01 {
        let duration = fade_in.min(total.max(0.01));
        fades.push(format!("fade=t=in:st=0:d={duration:.3}:color=black"));
    }
    let fade_out = f64::from(model.settings.fade_out);
    if fade_out > 0.01 {
        let duration = fade_out.min(total.max(0.01));
        fades.push(format!(
            "fade=t=out:st={:.3}:d={duration:.3}:color=black",
            (total - duration).max(0.0)
        ));
    }
    if !fades.is_empty() {
        filter.push_str(&format!("{current}{},format=yuv420p[vfade];", fades.join(",")));
        current = "[vfade]".to_string();
    }
    if let Some(rate) = output_fps {
        filter.push_str(&format!("{current}fps={rate},format=yuv420p[v];"));
    } else {
        filter.push_str(&format!("{current}format=yuv420p[v];"));
    }
    Ok(canvas_h)
}

fn append_audio_chain(
    filter: &mut String,
    model: &EditModel,
    sources: &[SourceMedia<'_>],
) -> Result<()> {
    let spans = model.spans();
    if spans.is_empty() {
        bail!("The edit has no kept spans");
    }
    if sources.is_empty() {
        bail!("The edit has no source media");
    }
    for span in &spans {
        if usize::from(span.source) >= sources.len() {
            bail!("The edit references an unknown source clip");
        }
    }
    if model.audio_detached {
        return append_detached_audio_chain(filter, model, sources);
    }
    let total = model.duration();
    let mut uses: Vec<Vec<usize>> = vec![Vec::new(); sources.len()];
    for (index, span) in spans.iter().enumerate() {
        uses[usize::from(span.source)].push(index);
    }
    // Split every input audio stream as many times as its source is used on the timeline.
    // Only streams that the edit actually consumes are split: unconnected asplit outputs make
    // FFmpeg reject the graph, for example for a muted primary track beside multiple spans.
    let source_streams = |source: usize| -> Vec<u32> {
        if source == 0 {
            model
                .tracks
                .iter()
                .filter(|track| !track.muted)
                .map(|track| track.stream_index)
                .collect()
        } else {
            sources.get(source).map(|media| media.audio_streams.to_vec()).unwrap_or_default()
        }
    };
    let mut branch_labels: HashMap<(usize, u32), Vec<String>> = HashMap::new();
    for (source, segments) in uses.iter().enumerate() {
        if segments.is_empty() {
            continue;
        }
        for stream in source_streams(source) {
            if segments.len() == 1 {
                branch_labels.insert((source, stream), vec![format!("[{source}:{stream}]")]);
            } else {
                let outs: String = (0..segments.len())
                    .map(|part| format!("[asrc{source}_{stream}_{part}]"))
                    .collect();
                filter.push_str(&format!("[{source}:{stream}]asplit={}{};", segments.len(), outs));
                branch_labels.insert(
                    (source, stream),
                    (0..segments.len())
                        .map(|part| format!("[asrc{source}_{stream}_{part}]"))
                        .collect(),
                );
            }
        }
    }
    let mut segment_position = vec![0usize; spans.len()];
    for segments in &uses {
        for (position, &index) in segments.iter().enumerate() {
            segment_position[index] = position;
        }
    }
    for (index, span) in spans.iter().enumerate() {
        if span.gap_before > 0.001 {
            filter.push_str(&format!(
                "anullsrc=r={EXPORT_SAMPLE_RATE}:cl=stereo,atrim=duration={:.9},asetpts=N/SR/TB[gapa{index}];",
                span.gap_before
            ));
        }
    }

    let mut timeline_cursor = 0.0_f64;
    for (index, span) in spans.iter().enumerate() {
        let source = usize::from(span.source);
        let info = sources[source].info;
        let length = span.length();
        let timeline_start = timeline_cursor + span.gap_before.max(0.0);
        timeline_cursor = timeline_start + length;
        let tracks = source_streams(source);
        let mut track_labels: Vec<(u32, String)> = Vec::new();
        for (track_index, stream) in tracks.iter().enumerate() {
            let Some(branch) = branch_labels
                .get(&(source, *stream))
                .and_then(|labels| labels.get(segment_position[index]))
                .cloned()
            else {
                continue;
            };
            let mut chain = format!("{branch}{}", alignment(info, *stream)?);
            chain.push_str(&format!(
                ",atrim=start={:.9}:end={:.9},asetpts=PTS-STARTPTS",
                span.start, span.end
            ));
            if span.is_freeze() {
                // A frozen span keeps silent audio for its timeline length.
                chain.push_str(&format!(
                    ",volume=0,apad,atrim=duration={length:.9},asetpts=N/SR/TB[ast{index}_{track_index}];"
                ));
            } else {
                if span.reverse {
                    chain.push_str(",areverse,asetpts=PTS-STARTPTS");
                }
                if (span.speed - 1.0).abs() > 1e-9 {
                    chain.push_str(&atempo_chain(span.speed));
                }
                chain.push_str(&format!(
                    ",apad,atrim=duration={length:.9},asetpts=N/SR/TB[ast{index}_{track_index}];"
                ));
            }
            filter.push_str(&chain);
            let raw_label = format!("[ast{index}_{track_index}]");
            let track = if source == 0 {
                model.tracks.iter().find(|track| track.stream_index == *stream)
            } else {
                None
            };
            let track_filters = track_audio_filters(track, timeline_start);
            if track_filters.is_empty() {
                track_labels.push((*stream, raw_label));
            } else {
                let filtered_label = format!("[atk{index}_{track_index}]");
                filter.push_str(&format!(
                    "{raw_label}{}{filtered_label};",
                    track_filters.trim_start_matches(',')
                ));
                track_labels.push((*stream, filtered_label));
            }
        }
        let fade_in = laqtah_contract::transition_fade_in(&spans, index);
        let fade_out = laqtah_contract::transition_fade_out(&spans, index);
        let mut fades = String::new();
        if fade_in > 0.02 {
            fades.push_str(&format!(",afade=t=in:st=0:d={fade_in:.3}"));
        }
        if fade_out > 0.02 {
            fades.push_str(&format!(
                ",afade=t=out:st={:.3}:d={fade_out:.3}",
                (length - fade_out).max(0.0)
            ));
        }
        fades.push_str(&segment_audio_filters(span.volume, span.fade_in, span.fade_out, length));
        if track_labels.is_empty() {
            filter.push_str(&format!(
                "anullsrc=r={EXPORT_SAMPLE_RATE}:cl=stereo,atrim=duration={length:.9},asetpts=N/SR/TB{fades}[sa{index}];"
            ));
            continue;
        }
        if track_labels.len() == 1 {
            filter.push_str(&format!(
                "{}aeval='clip(val(0),-1,1)|clip(val(1),-1,1)',aformat=channel_layouts=stereo,atrim=duration={length:.9},asetpts=N/SR/TB{fades}[sa{index}];",
                track_labels[0].1
            ));
        } else {
            let labels: String = track_labels.iter().map(|(_, label)| label.clone()).collect();
            filter.push_str(&format!(
                "{}amix=inputs={}:normalize=0:duration=longest:dropout_transition=0,aeval='clip(val(0),-1,1)|clip(val(1),-1,1)',aformat=channel_layouts=stereo,atrim=duration={length:.9},asetpts=N/SR/TB{fades}[sa{index}];",
                labels,
                track_labels.len()
            ));
        }
    }
    let mut inputs = String::new();
    let mut count = 0usize;
    for (index, span) in spans.iter().enumerate() {
        if span.gap_before > 0.001 {
            inputs.push_str(&format!("[gapa{index}]"));
            count += 1;
        }
        inputs.push_str(&format!("[sa{index}]"));
        count += 1;
    }
    filter.push_str(&format!("{inputs}concat=n={count}:v=0:a=1[amixraw];"));

    let mut tail = String::new();
    let fade_in = f64::from(model.settings.fade_in);
    if fade_in > 0.01 {
        let duration = fade_in.min(total.max(0.01));
        tail.push_str(&format!("afade=t=in:st=0:d={duration:.3}"));
    }
    let fade_out = f64::from(model.settings.fade_out);
    if fade_out > 0.01 {
        let duration = fade_out.min(total.max(0.01));
        if !tail.is_empty() {
            tail.push(',');
        }
        tail.push_str(&format!(
            "afade=t=out:st={:.3}:d={duration:.3}",
            (total - duration).max(0.0)
        ));
    }
    if !tail.is_empty() {
        tail.push(',');
    }
    filter
        .push_str(&format!("[amixraw]{tail}atrim=duration={total:.9},asetpts=PTS-STARTPTS[mix];"));
    Ok(())
}

fn append_detached_audio_chain(
    filter: &mut String,
    model: &EditModel,
    sources: &[SourceMedia<'_>],
) -> Result<()> {
    if model.audio_clips.len() > 4000 {
        bail!("Too many audio clips");
    }
    let total = model.duration();
    if !total.is_finite() || total < edits::MIN_TRIM_SECONDS {
        bail!("The edit has no timeline duration");
    }
    for clip in &model.audio_clips {
        let source = usize::from(clip.source);
        if source >= sources.len() {
            bail!("An audio clip references an unknown source clip");
        }
        if !sources[source].audio_streams.contains(&clip.stream_index) {
            bail!("An audio clip references an unknown audio stream");
        }
    }
    let audible: Vec<usize> = model
        .audio_clips
        .iter()
        .enumerate()
        .filter(|(_, clip)| {
            clip.source != 0
                || !model
                    .tracks
                    .iter()
                    .any(|track| track.stream_index == clip.stream_index && track.muted)
        })
        .map(|(index, _)| index)
        .collect();
    if audible.is_empty() {
        filter.push_str(&format!(
            "anullsrc=r={EXPORT_SAMPLE_RATE}:cl=stereo,atrim=duration={total:.9},asetpts=PTS-STARTPTS[amixraw];"
        ));
    } else {
        let mut use_counts: HashMap<(usize, u32), usize> = HashMap::new();
        for &index in &audible {
            let clip = &model.audio_clips[index];
            *use_counts.entry((usize::from(clip.source), clip.stream_index)).or_default() += 1;
        }
        let mut branch_labels: HashMap<(usize, u32), Vec<String>> = HashMap::new();
        for (&(source, stream), &count) in &use_counts {
            if count == 1 {
                branch_labels.insert((source, stream), vec![format!("[{source}:{stream}]")]);
            } else {
                let outs: String =
                    (0..count).map(|part| format!("[aclip{source}_{stream}_{part}]")).collect();
                filter.push_str(&format!("[{source}:{stream}]asplit={count}{outs};"));
                branch_labels.insert(
                    (source, stream),
                    (0..count).map(|part| format!("[aclip{source}_{stream}_{part}]")).collect(),
                );
            }
        }
        let mut used: HashMap<(usize, u32), usize> = HashMap::new();
        let mut labels = Vec::new();
        for &index in &audible {
            let clip = &model.audio_clips[index];
            let source = usize::from(clip.source);
            let key = (source, clip.stream_index);
            let part = *used.get(&key).unwrap_or(&0);
            *used.entry(key).or_default() += 1;
            let Some(branch) = branch_labels.get(&key).and_then(|labels| labels.get(part)) else {
                continue;
            };
            let length = clip.duration();
            let mut chain =
                format!("{branch}{}", alignment(sources[source].info, clip.stream_index)?);
            chain.push_str(&format!(
                ",atrim=start={:.9}:end={:.9},asetpts=PTS-STARTPTS",
                clip.source_start, clip.source_end
            ));
            if clip.reverse {
                chain.push_str(",areverse,asetpts=PTS-STARTPTS");
            }
            if (clip.speed - 1.0).abs() > 1e-9 {
                chain.push_str(&atempo_chain(clip.speed));
            }
            chain.push_str(&format!(",apad,atrim=duration={length:.9},asetpts=N/SR/TB"));
            let transition_in = f64::from(clip.transition_fade_in).clamp(0.0, length);
            if transition_in > 0.01 {
                chain.push_str(&format!(",afade=t=in:st=0:d={transition_in:.3}"));
            }
            let transition_out = f64::from(clip.transition_fade_out).clamp(0.0, length);
            if transition_out > 0.01 {
                chain.push_str(&format!(
                    ",afade=t=out:st={:.3}:d={transition_out:.3}",
                    (length - transition_out).max(0.0)
                ));
            }
            chain.push_str(&segment_audio_filters(
                clip.volume,
                clip.fade_in,
                clip.fade_out,
                length,
            ));
            let track = if source == 0 {
                model.tracks.iter().find(|track| track.stream_index == clip.stream_index)
            } else {
                None
            };
            chain.push_str(&track_audio_filters(track, clip.start.max(0.0)));
            let delay_ms = (clip.start.max(0.0) * 1000.0).round() as u64;
            if delay_ms > 0 {
                chain.push_str(&format!(",adelay={delay_ms}:all=1"));
            }
            chain
                .push_str(&format!(",apad,atrim=duration={total:.9},asetpts=N/SR/TB[acl{index}];"));
            filter.push_str(&chain);
            labels.push(format!("[acl{index}]"));
        }
        if labels.is_empty() {
            filter.push_str(&format!(
                "anullsrc=r={EXPORT_SAMPLE_RATE}:cl=stereo,atrim=duration={total:.9},asetpts=PTS-STARTPTS[amixraw];"
            ));
        } else if labels.len() == 1 {
            filter.push_str(&format!(
                "{}aeval='clip(val(0),-1,1)|clip(val(1),-1,1)',aformat=channel_layouts=stereo,atrim=duration={total:.9},asetpts=N/SR/TB[amixraw];",
                labels[0]
            ));
        } else {
            let inputs = labels.join("");
            filter.push_str(&format!(
                "{inputs}amix=inputs={}:normalize=0:duration=longest:dropout_transition=0,aeval='clip(val(0),-1,1)|clip(val(1),-1,1)',aformat=channel_layouts=stereo,atrim=duration={total:.9},asetpts=N/SR/TB[amixraw];",
                labels.len()
            ));
        }
    }
    let mut tail = String::new();
    let fade_in = f64::from(model.settings.fade_in);
    if fade_in > 0.01 {
        let duration = fade_in.min(total.max(0.01));
        tail.push_str(&format!("afade=t=in:st=0:d={duration:.3}"));
    }
    let fade_out = f64::from(model.settings.fade_out);
    if fade_out > 0.01 {
        let duration = fade_out.min(total.max(0.01));
        if !tail.is_empty() {
            tail.push(',');
        }
        tail.push_str(&format!(
            "afade=t=out:st={:.3}:d={duration:.3}",
            (total - duration).max(0.0)
        ));
    }
    if !tail.is_empty() {
        tail.push(',');
    }
    filter
        .push_str(&format!("[amixraw]{tail}atrim=duration={total:.9},asetpts=PTS-STARTPTS[mix];"));
    Ok(())
}

#[cfg(test)]
fn single_source_audio(info: &MediaInfo) -> Vec<u32> {
    info.audio_streams().iter().map(|stream| stream.index).collect()
}

fn build_multi(
    model: &EditModel,
    sources: &[SourceMedia<'_>],
    output_dims: Option<(u32, u32)>,
    format: ExportFormat,
    graphic_inputs: &[Option<usize>],
    output_fps: Option<u32>,
) -> Result<String> {
    let mut filter = String::new();
    match format {
        ExportFormat::Mp4 => {
            append_video_chain(
                &mut filter,
                model,
                sources,
                output_dims,
                graphic_inputs,
                output_fps,
            )?;
            append_audio_chain(&mut filter, model, sources)?;
        }
        ExportFormat::Gif => {
            append_video_chain(&mut filter, model, sources, output_dims, graphic_inputs, None)?;
            filter.push_str(
                "[v]fps=15,split[gifa][gifb];[gifa]palettegen=stats_mode=diff[p];[gifb][p]paletteuse=dither=bayer:bayer_scale=4[gif];",
            );
        }
    }
    Ok(filter)
}

/// The pure FFmpeg filter graph for an MP4 timeline export from one or more sources.
#[allow(dead_code)]
pub(crate) fn build_filter_multi(
    model: &EditModel,
    sources: &[SourceMedia<'_>],
    output_dims: Option<(u32, u32)>,
) -> Result<String> {
    build_multi(model, sources, output_dims, ExportFormat::Mp4, &[], None)
}

/// Single-source wrapper used by the filter-builder unit tests.
#[cfg(test)]
pub(crate) fn build_filter(
    model: &EditModel,
    info: &MediaInfo,
    output_dims: Option<(u32, u32)>,
) -> Result<String> {
    let audio = single_source_audio(info);
    let sources = [SourceMedia { info, audio_streams: &audio }];
    build_filter_multi(model, &sources, output_dims)
}

/// The pure FFmpeg filter graph for an animated GIF export.
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn build_gif_filter(
    model: &EditModel,
    info: &MediaInfo,
    output_dims: Option<(u32, u32)>,
) -> Result<String> {
    let audio = single_source_audio(info);
    let sources = [SourceMedia { info, audio_streams: &audio }];
    build_multi(model, &sources, output_dims, ExportFormat::Gif, &[], None)
}

/// A piecewise-linear FFmpeg expression for one animated text property. `at` is stored in
/// seconds after the overlay's start; the expression uses timeline time `t`.
fn keyed_expression(
    text: &TextOverlay,
    read: impl Fn(&laqtah_contract::TextKeyframe) -> f32,
) -> String {
    let keys = &text.keyframes;
    let value = |index: usize| read(&keys[index]);
    let last = keys.len() - 1;
    if last == 0 {
        return format!("{:.6}", value(0));
    }
    let mut expr = format!("{:.6}", value(last));
    for pair in keys.windows(2).rev() {
        let (ta, tb) = (text.start + pair[0].at, text.start + pair[1].at);
        let (va, vb) = (read(&pair[0]), read(&pair[1]));
        let segment = if (tb - ta).abs() < 1e-9 {
            format!("{va:.6}")
        } else {
            format!("({va:.6}+({vb:.6}-({va:.6}))*(t-({ta:.6}))/({:.6}))", tb - ta)
        };
        expr = format!("if(lt(t,{tb:.6}),{segment},{expr})");
    }
    format!("if(lt(t,{:.6}),{:.6},{expr})", text.start + keys[0].at, value(0))
}

/// One drawtext filter for a text overlay, using the work folder's relative file names.
fn drawtext_filter(text: &TextOverlay, index: usize, output_height: u32) -> String {
    let font = font_file_name(text.font, text.weight);
    let size = ((f64::from(text.size) * f64::from(output_height)).round() as u32).max(8);
    let color = text.color.trim_start_matches('#');
    let mut filter = if text.keyframes.is_empty() {
        format!(
            "drawtext=fontfile={font}:textfile=text-{index}.txt:expansion=none:fontsize={size}:fontcolor=0x{color}@{:.3}:x=(w*{:.5})-(text_w/2):y=(h*{:.5})-(text_h/2):enable='between(t,{:.3},{:.3})'",
            text.opacity, text.x, text.y, text.start, text.end
        )
    } else {
        let x = keyed_expression(text, |key| key.x);
        let y = keyed_expression(text, |key| key.y);
        let scale = keyed_expression(text, |key| key.scale.max(0.1));
        let opacity = keyed_expression(text, |key| key.opacity.clamp(0.0, 1.0));
        format!(
            "drawtext=fontfile={font}:textfile=text-{index}.txt:expansion=none:fontsize='{size}*({scale})':fontcolor=0x{color}@1.000:x='(w*({x}))-(text_w/2)':y='(h*({y}))-(text_h/2)':alpha='{opacity}':enable='between(t,{:.3},{:.3})'",
            text.start, text.end
        )
    };
    if text.outline {
        let border = ((output_height as f32 * 0.004).round() as u32).max(2);
        filter.push_str(&format!(":borderw={border}:bordercolor=black@0.65"));
    }
    filter
}

/// Writes the text files used by the drawtext filters into the work folder.
fn prepare_text_files(model: &EditModel, work: &Path) -> Result<()> {
    for (index, text) in model.texts.iter().enumerate() {
        std::fs::write(work.join(format!("text-{index}.txt")), text.text.as_bytes())
            .with_context(|| "Could not prepare the text overlay for export")?;
    }
    for (index, graphic) in model.graphics.iter().enumerate() {
        if graphic.kind == GraphicKind::Sticker {
            std::fs::write(work.join(format!("sticker-{index}.txt")), graphic.sticker.as_bytes())
                .with_context(|| "Could not prepare the sticker for export")?;
        }
    }
    for (index, cue) in model.captions.iter().enumerate() {
        std::fs::write(work.join(format!("caption-{index}.txt")), cue.text.as_bytes())
            .with_context(|| "Could not prepare the caption for export")?;
    }
    Ok(())
}

/// Video bitrate for a Discord export, keeping audio plus container overhead inside the cap.
fn discord_video_kbps(duration: f64, max_mb: u32) -> u32 {
    let cap_bytes = f64::from(max_mb.max(1)) * 1_000_000.0;
    let total_kbps = cap_bytes * 8.0 / 1000.0 / duration.max(0.05) * 0.92;
    let audio_kbps = 128.0;
    (total_kbps - audio_kbps).clamp(120.0, 60_000.0).round() as u32
}

fn run_ffmpeg(
    bin: &str,
    args: Vec<OsString>,
    work: &Path,
    duration: f64,
    cancel: &AtomicBool,
    progress: &dyn Fn(f64),
) -> Result<()> {
    let mut child = super::super::process::OwnedChild::spawn(
        Command::new(bin)
            .args(args)
            .current_dir(work)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;
    let output = child.stdout.take().context("Missing progress pipe")?;
    let errors = child.stderr.take().context("Missing stderr")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(8);
    let reader = std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(output).lines().map_while(Result::ok) {
            if let Some(value) = line.strip_prefix("out_time_us=")
                && let Ok(us) = value.parse::<f64>()
            {
                let _ = tx.try_send((us / 1e6 / duration.max(0.001)).clamp(0.0, 1.0));
            }
        }
    });
    let stderr = std::thread::spawn(move || {
        use std::io::Read;
        let mut text = String::new();
        let _ = errors.take(65536).read_to_string(&mut text);
        text
    });
    let status = loop {
        for fraction in rx.try_iter() {
            progress(fraction);
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            let _ = stderr.join();
            bail!("Export cancelled; original untouched");
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    let _ = reader.join();
    let error = stderr.join().unwrap_or_default();
    if !status.success() {
        bail!("Export failed: {error}");
    }
    Ok(())
}

fn validation_failed<T>(temp: &Path) -> Result<T> {
    let _ = std::fs::remove_file(temp);
    bail!("Export validation failed; temporary file removed")
}

/// Writes an edited clip with full timeline support and export options.
///
/// The source recording is never modified. The output is written to a temporary file next to
/// the destination and promoted only after probing confirms the result.
/// Writes an edited clip from one input (the primary source). Kept for callers and tests of
/// single-source projects; multi-clip projects call [`export_timeline_cancellable`].
pub fn export_project_cancellable(
    bin: &str,
    input: &Path,
    model: &EditModel,
    options: &ExportOptions,
    dest: &Path,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(f64),
) -> Result<f64> {
    export_timeline_cancellable(bin, &[input.to_path_buf()], model, options, dest, cancel, progress)
}

/// Writes an edited clip from its primary input plus any extra sources referenced by
/// `model.sources` (in that order). The source recordings are never modified.
pub fn export_timeline_cancellable(
    bin: &str,
    inputs: &[PathBuf],
    model: &EditModel,
    options: &ExportOptions,
    dest: &Path,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(f64),
) -> Result<f64> {
    use laqtah_contract::ExportFormat;
    if inputs.is_empty() {
        bail!("The edit has no source recordings");
    }
    if inputs.len() != 1 + model.sources.len() {
        bail!("The edit references clips that were not supplied");
    }
    let mut probes = Vec::with_capacity(inputs.len());
    let mut audio_streams: Vec<Vec<u32>> = Vec::with_capacity(inputs.len());
    for path in inputs {
        let info = media::probe_cancellable(&crate::tools::ffprobe(), path, &cancel)?;
        let streams: Vec<u32> =
            independent_streams(path, &info).iter().map(|stream| stream.index).collect();
        audio_streams.push(streams);
        probes.push(info);
    }
    edits::validate(model, probes[0].duration_seconds, &audio_streams[0])?;
    for span in model.spans() {
        let source = usize::from(span.source);
        let info = probes.get(source).context("The edit references an unknown source clip")?;
        if span.end > info.duration_seconds + 0.05 {
            bail!("A kept span is outside its source recording");
        }
    }
    for clip in &model.audio_clips {
        let source = usize::from(clip.source);
        if source > 0 {
            let info =
                probes.get(source).context("An audio clip references an unknown source clip")?;
            if clip.source_end > info.duration_seconds + 0.05 {
                bail!("An audio clip is outside its source recording");
            }
        }
    }
    let input = inputs[0].as_path();
    if dest.exists() || input.canonicalize()? == dest.canonicalize().unwrap_or_default() {
        bail!("Destination already exists; original/export kept unchanged");
    }
    let parent = dest.parent().context("Missing export folder")?;
    std::fs::create_dir_all(parent)?;
    let progress = &progress;
    let total = model.duration();
    let format = options.format;

    // Fast trim: stream-copy a single kept span when no edit would need re-encoding.
    if format == ExportFormat::Mp4
        && inputs.len() == 1
        && options.preset == ExportPreset::Fast
        && options.resolution == ExportResolution::Source
        && options.fps == ExportFps::Source
        && fast_eligible(model)
    {
        match export_fast_copy(bin, input, model, dest, parent, &cancel, progress) {
            Ok(Some(seconds)) => return Ok(seconds),
            Ok(None) => {}
            Err(_) if cancel.load(Ordering::Relaxed) => {
                bail!("Export cancelled; original untouched")
            }
            Err(_) => {}
        }
    }

    let output_dims = output_dimensions(&probes[0], options.resolution)?;
    let canvas = Some(pixel_shape(model, &probes[0], output_dims)?.1);
    let work = parent.join(format!(".{}.work", library::new_clip_id()));
    let mut graphic_inputs = vec![None; model.graphics.len()];
    let mut extra_args: Vec<OsString> = Vec::new();
    let mut next_input = inputs.len();
    for (index, graphic) in model.graphics.iter().enumerate() {
        match graphic.kind {
            GraphicKind::Image => {
                let path = PathBuf::from(&graphic.path);
                if !path.is_file() {
                    bail!("Image overlay file is missing: {}", path.display());
                }
                let animated = path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("gif") || ext.eq_ignore_ascii_case("webp")
                });
                if animated {
                    extra_args.push("-stream_loop".into());
                    extra_args.push("-1".into());
                } else {
                    extra_args.push("-loop".into());
                    extra_args.push("1".into());
                    extra_args.push("-framerate".into());
                    extra_args.push("30".into());
                }
                extra_args.push("-t".into());
                extra_args.push(format!("{total:.9}").into());
                extra_args.push("-i".into());
                extra_args.push(path.into_os_string());
                graphic_inputs[index] = Some(next_input);
                next_input += 1;
            }
            GraphicKind::Shape => {
                extra_args.push("-loop".into());
                extra_args.push("1".into());
                extra_args.push("-framerate".into());
                extra_args.push("30".into());
                extra_args.push("-t".into());
                extra_args.push(format!("{total:.9}").into());
                extra_args.push("-i".into());
                extra_args.push(work.join(format!("shape-{index}.png")).into_os_string());
                graphic_inputs[index] = Some(next_input);
                next_input += 1;
            }
            GraphicKind::Sticker | GraphicKind::BlurBox => {}
        }
    }
    let source_media: Vec<SourceMedia<'_>> = probes
        .iter()
        .zip(audio_streams.iter())
        .map(|(info, streams)| SourceMedia { info, audio_streams: streams })
        .collect();
    let filter = match format {
        ExportFormat::Mp4 => build_multi(
            model,
            &source_media,
            output_dims,
            ExportFormat::Mp4,
            &graphic_inputs,
            options.fps.value(),
        )?,
        ExportFormat::Gif => build_multi(
            model,
            &source_media,
            output_dims,
            ExportFormat::Gif,
            &graphic_inputs,
            None,
        )?,
    };
    let temp = parent.join(format!(".{}.partial.{}", library::new_clip_id(), format.extension()));
    let discord = format == ExportFormat::Mp4 && options.preset == ExportPreset::Discord;
    let max_size_mb = if options.max_size_mb == 0 { 20 } else { options.max_size_mb.max(1) };
    let max_bytes = if discord { Some(u64::from(max_size_mb) * 1_000_000) } else { None };
    let mut video_kbps = if discord { Some(discord_video_kbps(total, max_size_mb)) } else { None };
    let result = (|| -> Result<f64> {
        std::fs::create_dir_all(&work)?;
        prepare_text_files(model, &work)?;
        prepare_fonts(model, &work)?;
        prepare_graphics(model, &work, canvas)?;
        match format {
            ExportFormat::Mp4 => {
                let mut attempts = 0;
                loop {
                    let mut args: Vec<OsString> =
                        vec!["-v".into(), "error".into(), "-nostdin".into(), "-n".into()];
                    for input in inputs {
                        args.push("-i".into());
                        args.push(input.as_os_str().to_owned());
                    }
                    args.extend(extra_args.iter().cloned());
                    args.extend([
                        "-filter_complex".into(),
                        filter.clone().into(),
                        "-map".into(),
                        "[v]".into(),
                        "-map".into(),
                        "[mix]".into(),
                        "-c:v".into(),
                        "libx264".into(),
                        "-threads".into(),
                        "2".into(),
                        "-preset".into(),
                        "veryfast".into(),
                        "-pix_fmt".into(),
                        "yuv420p".into(),
                        "-movflags".into(),
                        "+faststart".into(),
                        "-progress".into(),
                        "pipe:1".into(),
                    ]);
                    if let Some(kbps) = video_kbps {
                        args.extend([
                            "-b:v".into(),
                            format!("{kbps}k").into(),
                            "-maxrate".into(),
                            format!("{kbps}k").into(),
                            "-bufsize".into(),
                            format!("{}k", kbps.saturating_mul(2)).into(),
                            "-c:a".into(),
                            "aac".into(),
                            "-b:a".into(),
                            "128k".into(),
                        ]);
                    } else {
                        let quality = options.quality.min(100) as u32;
                        let crf = 26u32.saturating_sub(quality / 10);
                        args.extend([
                            "-crf".into(),
                            crf.to_string().into(),
                            "-c:a".into(),
                            "aac".into(),
                            "-b:a".into(),
                            "192k".into(),
                        ]);
                    }
                    args.push(temp.as_os_str().to_owned());
                    let run = run_ffmpeg(bin, args, &work, total, &cancel, progress);
                    if let Err(error) = run {
                        let _ = std::fs::remove_file(&temp);
                        return Err(error);
                    }
                    if let (Some(limit), Some(kbps)) = (max_bytes, video_kbps)
                        && attempts < 3
                        && std::fs::metadata(&temp).map(|meta| meta.len()).unwrap_or(0) > limit
                        && kbps > 120
                    {
                        attempts += 1;
                        video_kbps = Some(((f64::from(kbps) * 0.8).round() as u32).max(120));
                        let _ = std::fs::remove_file(&temp);
                        continue;
                    }
                    break;
                }
            }
            ExportFormat::Gif => {
                let mut args: Vec<OsString> =
                    vec!["-v".into(), "error".into(), "-nostdin".into(), "-n".into()];
                for input in inputs {
                    args.push("-i".into());
                    args.push(input.as_os_str().to_owned());
                }
                args.extend(extra_args.iter().cloned());
                args.extend([
                    "-filter_complex".into(),
                    filter.clone().into(),
                    "-map".into(),
                    "[gif]".into(),
                    "-loop".into(),
                    "0".into(),
                    "-progress".into(),
                    "pipe:1".into(),
                    temp.as_os_str().to_owned(),
                ]);
                if let Err(error) = run_ffmpeg(bin, args, &work, total, &cancel, progress) {
                    let _ = std::fs::remove_file(&temp);
                    return Err(error);
                }
            }
        }
        let result = match media::probe_cancellable(&crate::tools::ffprobe(), &temp, &cancel) {
            Ok(result) => result,
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                return Err(error);
            }
        };
        let valid = match format {
            ExportFormat::Mp4 => {
                (result.duration_seconds - total).abs() <= 0.25
                    && result.video_streams().len() == 1
                    && result.audio_streams().len() == 1
            }
            ExportFormat::Gif => {
                result.duration_seconds > 0.02
                    && (result.duration_seconds - total).abs() <= 0.8
                    && result.video_streams().len() == 1
                    && result.audio_streams().is_empty()
            }
        };

        if !valid {
            return validation_failed(&temp);
        }
        if let Some(limit) = max_bytes
            && std::fs::metadata(&temp).map(|meta| meta.len()).unwrap_or(0) > limit
        {
            let _ = std::fs::remove_file(&temp);
            bail!("Clip is too long to fit Discord's size limit at a usable bitrate");
        }
        if cancel.load(Ordering::SeqCst) {
            let _ = std::fs::remove_file(&temp);
            bail!("Export cancelled; original untouched");
        }
        storage::promote(&temp, dest)?;
        progress(1.0);
        Ok(result.duration_seconds)
    })();
    let _ = std::fs::remove_dir_all(&work);
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Stream-copies one simple trim. Returns `Ok(None)` when the copy is not a valid result so
/// the caller can fall back to a frame-exact re-encode.
fn export_fast_copy(
    bin: &str,
    input: &Path,
    model: &EditModel,
    dest: &Path,
    parent: &Path,
    cancel: &Arc<AtomicBool>,
    progress: &dyn Fn(f64),
) -> Result<Option<f64>> {
    let span = model.spans()[0];
    let length = span.length();
    let temp = parent.join(format!(".{}.partial.mp4", library::new_clip_id()));
    let mut args: Vec<OsString> = vec![
        "-v".into(),
        "error".into(),
        "-nostdin".into(),
        "-n".into(),
        "-ss".into(),
        format!("{:.9}", span.start).into(),
        "-i".into(),
        input.as_os_str().to_owned(),
        "-t".into(),
        format!("{:.9}", length).into(),
        "-map".into(),
        "0:v:0".into(),
    ];
    for track in &model.tracks {
        args.extend(["-map".into(), format!("0:{}", track.stream_index).into()]);
    }
    args.extend([
        "-c".into(),
        "copy".into(),
        "-avoid_negative_ts".into(),
        "make_zero".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-progress".into(),
        "pipe:1".into(),
        temp.as_os_str().to_owned(),
    ]);
    let work = parent.to_path_buf();
    let result = (|| -> Result<Option<f64>> {
        run_ffmpeg(bin, args, &work, length, cancel, progress)?;
        let probe = media::probe_cancellable(&crate::tools::ffprobe(), &temp, cancel)?;
        if probe.video_streams().len() != 1
            || probe.audio_streams().len() != model.tracks.len()
            || probe.duration_seconds <= 0.05
            || (probe.duration_seconds - length).abs() > 2.0
        {
            return Ok(None);
        }
        if cancel.load(Ordering::SeqCst) {
            bail!("Export cancelled; original untouched");
        }
        storage::promote(&temp, dest)?;
        progress(1.0);
        Ok(Some(probe.duration_seconds))
    })();
    if result.as_ref().map(|value| value.is_none()).unwrap_or(true) {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use laqtah_contract::{EditSegment, StreamInfo, TextOverlay, TrackEdit};

    fn stream(index: u32, kind: &str, width: Option<u32>, height: Option<u32>) -> StreamInfo {
        StreamInfo {
            index,
            codec_type: kind.into(),
            codec_name: "h264".into(),
            width,
            height,
            avg_frame_rate: None,
            channels: (kind == "audio").then_some(2),
            sample_rate: (kind == "audio").then_some(48_000),
            title: None,
            start_seconds: 0.0,
        }
    }

    fn info() -> MediaInfo {
        MediaInfo {
            format_name: "mp4".into(),
            duration_seconds: 20.0,
            size_bytes: 10,
            streams: vec![
                stream(0, "video", Some(1920), Some(1080)),
                stream(1, "audio", None, None),
            ],
        }
    }

    fn model() -> EditModel {
        let mut model = EditModel {
            clip_id: "clip".into(),
            trim_start: 0.0,
            trim_end: 20.0,
            tracks: vec![TrackEdit::neutral(1)],
            version: 1,
            segments: vec![EditSegment::new(1.0, 3.0), EditSegment::new(6.0, 9.0)],
            sources: Vec::new(),
            settings: Default::default(),
            texts: vec![TextOverlay {
                id: "t1".into(),
                text: "GG WP".into(),
                start: 1.5,
                end: 4.0,
                layer: 0,
                x: 0.5,
                y: 0.7,
                size: 0.09,
                color: "#ff7a45".into(),
                font: TextFont::Sans,
                weight: 700,
                outline: true,
                opacity: 1.0,
                keyframes: vec![
                    laqtah_contract::TextKeyframe {
                        at: 0.0,
                        x: 0.3,
                        y: 0.25,
                        scale: 1.0,
                        opacity: 1.0,
                    },
                    laqtah_contract::TextKeyframe {
                        at: 2.0,
                        x: 0.7,
                        y: 0.75,
                        scale: 1.4,
                        opacity: 0.6,
                    },
                ],
            }],
            graphics: Vec::new(),
            captions: Vec::new(),
            markers: Vec::new(),
            audio_detached: false,
            audio_clips: Vec::new(),
        };
        model.sync_trim_bounds();
        model
    }

    #[test]
    fn filter_graph_joins_spans_and_draws_text() {
        let filter = build_filter(&model(), &info(), None).unwrap();
        assert!(filter.contains("[0:v:0]split=2[vsrc0_0][vsrc0_1];"));
        assert!(
            filter.contains("[vsrc0_0]trim=start=1.000000000:end=3.000000000,setpts=PTS-STARTPTS")
        );
        assert!(
            filter.contains("[vsrc0_1]trim=start=6.000000000:end=9.000000000,setpts=PTS-STARTPTS")
        );
        assert!(filter.contains("[sv0][sv1]concat=n=2:v=1:a=0[vcat];"));
        assert!(filter.contains("drawtext=fontfile=font-sans-bold.ttf:textfile=text-0.txt"));
        assert!(filter.contains("fontsize='97*("));
        assert!(filter.contains("fontcolor=0xff7a45@1.000"));
        assert!(filter.contains("alpha='if("));
        assert!(filter.contains("enable='between(t,1.500,4.000)'"));
        assert!(filter.contains("[0:1]asplit=2[asrc0_1_0][asrc0_1_1];"));
        assert!(filter.contains("[sa0][sa1]concat=n=2:v=0:a=1[amixraw];"));
        assert!(filter.contains("[mix];"));
    }

    #[test]
    fn filter_graph_applies_speed_reverse_freeze_graphics_and_captions() -> Result<()> {
        let mut model = model();
        model.texts.clear();
        model.segments = vec![
            EditSegment {
                start: 0.0,
                end: 2.0,
                source: 0,
                gap_before: 0.0,
                speed: 2.0,
                reverse: false,
                transition: laqtah_contract::TransitionKind::None,
                transition_seconds: 0.5,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
            EditSegment {
                start: 0.0,
                end: 1.0,
                source: 0,
                gap_before: 0.0,
                speed: 1.0,
                reverse: true,
                transition: laqtah_contract::TransitionKind::None,
                transition_seconds: 0.5,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
            EditSegment {
                start: 2.0,
                end: 3.0,
                source: 0,
                gap_before: 0.0,
                speed: 0.0,
                reverse: false,
                transition: laqtah_contract::TransitionKind::None,
                transition_seconds: 0.5,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
        ];
        model.graphics = vec![
            GraphicOverlay {
                id: "shape".into(),
                kind: GraphicKind::Shape,
                start: 0.2,
                end: 1.2,
                layer: 0,
                x: 0.3,
                y: 0.4,
                width: 0.2,
                height: 0.2,
                opacity: 0.8,
                color: "#5fd0b6".into(),
                shape: ShapeKind::Ellipse,
                path: String::new(),
                sticker: "★".into(),
                blur: 20.0,
                radius: 0.1,
            },
            GraphicOverlay {
                id: "sticker".into(),
                kind: GraphicKind::Sticker,
                start: 0.5,
                end: 1.5,
                layer: 0,
                x: 0.7,
                y: 0.3,
                width: 0.2,
                height: 0.2,
                opacity: 1.0,
                color: "#ffd166".into(),
                shape: ShapeKind::Rectangle,
                path: String::new(),
                sticker: "★".into(),
                blur: 20.0,
                radius: 0.1,
            },
            GraphicOverlay {
                id: "blur".into(),
                kind: GraphicKind::BlurBox,
                start: 0.5,
                end: 2.0,
                layer: 0,
                x: 0.5,
                y: 0.5,
                width: 0.4,
                height: 0.3,
                opacity: 1.0,
                color: "#ffffff".into(),
                shape: ShapeKind::Rectangle,
                path: String::new(),
                sticker: "★".into(),
                blur: 12.0,
                radius: 0.1,
            },
            GraphicOverlay {
                id: "image".into(),
                kind: GraphicKind::Image,
                start: 0.5,
                end: 2.5,
                layer: 0,
                x: 0.2,
                y: 0.8,
                width: 0.25,
                height: 0.25,
                opacity: 0.9,
                color: "#ffffff".into(),
                shape: ShapeKind::Rectangle,
                path: "/tmp/laqtah-logo.png".into(),
                sticker: "★".into(),
                blur: 20.0,
                radius: 0.1,
            },
        ];
        model.captions = vec![laqtah_contract::CaptionCue {
            id: "cap".into(),
            start: 0.2,
            end: 2.8,
            text: "Hello captions".into(),
            layer: 0,
        }];
        model.sync_trim_bounds();
        assert!((model.duration() - 3.0).abs() < 1e-9);
        let info = info();
        let audio = single_source_audio(&info);
        let sources = [SourceMedia { info: &info, audio_streams: &audio }];
        let graphics = [Some(1), None, None, Some(2)];
        let filter = build_multi(&model, &sources, None, ExportFormat::Mp4, &graphics, None)?;
        assert!(filter.contains("setpts=PTS/2.000000"), "{filter}");
        assert!(filter.contains("reverse,setpts=PTS-STARTPTS"), "{filter}");
        assert!(filter.contains("tpad=stop_mode=clone"), "{filter}");
        assert!(filter.contains("atempo=2.000000"), "{filter}");
        assert!(filter.contains("areverse,asetpts=PTS-STARTPTS"), "{filter}");
        assert!(filter.contains("volume=0,apad,atrim=duration=1.000000000"), "{filter}");
        assert!(filter.contains("boxblur=12:2"), "{filter}");
        assert!(filter.contains("[1:v:0]scale="), "{filter}");
        assert!(filter.contains("[2:v:0]scale="), "{filter}");
        assert!(filter.contains("sticker-1.txt"), "{filter}");
        assert!(filter.contains("caption-0.txt"), "{filter}");
        Ok(())
    }

    #[test]
    fn filter_graph_inserts_black_and_silent_gaps() -> Result<()> {
        let mut model = model();
        model.texts.clear();
        model.segments = vec![
            EditSegment {
                start: 1.0,
                end: 3.0,
                source: 0,
                gap_before: 0.5,
                speed: 1.0,
                reverse: false,
                transition: laqtah_contract::TransitionKind::None,
                transition_seconds: 0.5,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
            EditSegment {
                start: 6.0,
                end: 9.0,
                source: 0,
                gap_before: 1.25,
                speed: 1.0,
                reverse: false,
                transition: laqtah_contract::TransitionKind::None,
                transition_seconds: 0.5,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
        ];
        model.sync_trim_bounds();
        assert!((model.duration() - 6.75).abs() < 1e-9);
        let filter = build_filter(&model, &info(), None)?;
        assert!(filter.contains("color=c=black:s=1920x1080:r=30:d=0.500000000"), "{filter}");
        assert!(filter.contains("color=c=black:s=1920x1080:r=30:d=1.250000000"), "{filter}");
        assert!(filter.contains("[gapv0][sv0][gapv1][sv1]concat=n=4:v=1:a=0[vcat];"), "{filter}");
        assert!(
            filter.contains(
                "anullsrc=r=48000:cl=stereo,atrim=duration=0.500000000,asetpts=N/SR/TB[gapa0];"
            ),
            "{filter}"
        );
        assert!(
            filter.contains("[gapa0][sa0][gapa1][sa1]concat=n=4:v=0:a=1[amixraw];"),
            "{filter}"
        );
        assert!(
            filter.contains("atrim=duration=6.750000000,asetpts=PTS-STARTPTS[mix];"),
            "{filter}"
        );
        Ok(())
    }

    #[test]
    fn filter_graph_handles_single_span_and_scaled_resolution() {
        let mut single = model();
        single.segments.clear();
        single.texts.clear();
        single.trim_start = 1.0;
        single.trim_end = 4.0;
        let filter = build_filter(&single, &info(), Some((1920, 1080))).unwrap();
        assert!(
            filter.contains("[0:v:0]trim=start=1.000000000:end=4.000000000,setpts=PTS-STARTPTS")
        );
        assert!(filter.contains("scale=1920:1080:force_original_aspect_ratio=decrease"));
        assert!(filter.contains("[sv0]concat=n=1:v=1:a=0[vcat];"));
        assert!(
            filter.contains("[0:1]") && filter.contains("atrim=start=1.000000000:end=4.000000000")
        );
        assert!(!filter.contains("concat=n=2"));
    }

    #[test]
    fn filter_graph_keeps_flat_audio_and_honors_viewer_mutes() {
        let mut info = info();
        info.streams.push(stream(2, "audio", None, None));
        let mut flat = model();
        flat.segments.clear();
        flat.texts.clear();
        flat.trim_start = 0.0;
        flat.trim_end = 5.0;
        flat.tracks.push(TrackEdit::neutral(2));
        let filter = build_filter(&flat, &info, None).unwrap();
        assert!(filter.contains("[ast0_0]"), "{filter}");
        assert!(filter.contains("[ast0_1]"), "{filter}");
        assert!(!filter.contains("volume="), "{filter}");
        assert!(!filter.contains("afftdn"), "{filter}");
        assert!(!filter.contains("dynaudnorm"), "{filter}");
        assert!(!filter.contains("sidechaincompress"), "{filter}");

        let mut muted = model();
        muted.segments.clear();
        muted.texts.clear();
        muted.trim_start = 0.0;
        muted.trim_end = 5.0;
        muted.tracks[0].muted = true;
        let filter = build_filter(&muted, &info, None).unwrap();
        assert!(filter.contains(
            "anullsrc=r=48000:cl=stereo,atrim=duration=5.000000000,asetpts=N/SR/TB[sa0];"
        ));
    }

    #[test]
    fn filter_graph_applies_video_transform_and_segment_audio_envelopes() {
        let mut transformed = model();
        transformed.texts.clear();
        transformed.segments = vec![EditSegment {
            start: 0.0,
            end: 2.0,
            source: 0,
            gap_before: 0.0,
            speed: 1.0,
            reverse: false,
            transition: laqtah_contract::TransitionKind::None,
            transition_seconds: 0.5,
            transform: laqtah_contract::VideoTransform {
                scale: 1.5,
                offset_x: 0.1,
                offset_y: -0.2,
                rotation: 30.0,
            },
            volume: 0.5,
            fade_in: 1.0,
            fade_out: 0.5,
        }];
        transformed.sync_trim_bounds();
        let filter = build_filter(&transformed, &info(), None).unwrap();
        assert!(filter.contains("split=2[fg0][bg0];"), "{filter}");
        assert!(filter.contains("scale=iw*1.500000:ih*1.500000"), "{filter}");
        assert!(filter.contains("rotate=0.523599:ow=rotw(0.523599)"), "{filter}");
        assert!(
            filter.contains("overlay=x='(W-w)/2+(0.100000)*W':y='(H-h)/2+(-0.200000)*H'"),
            "{filter}"
        );
        assert!(filter.contains(",volume=0.500,afade=t=in:st=0:d=1.000"), "{filter}");
        assert!(filter.contains("afade=t=out:st=1.500:d=0.500"), "{filter}");
        assert!(!fast_eligible(&transformed));
        let mut volume_only = model();
        volume_only.segments = vec![EditSegment { volume: 0.5, ..EditSegment::new(1.0, 3.0) }];
        assert!(!fast_eligible(&volume_only));
    }

    #[test]
    fn fast_copy_is_limited_to_simple_trims() {
        let mut simple = model();
        simple.segments.clear();
        simple.texts.clear();
        assert!(fast_eligible(&simple));
        let mut split = simple.clone();
        split.segments = vec![EditSegment::new(0.0, 4.0), EditSegment::new(8.0, 12.0)];
        assert!(!fast_eligible(&split));
        let mut muted = simple.clone();
        muted.tracks[0].muted = true;
        assert!(!fast_eligible(&muted), "muted tracks need re-encoding");
        let mut extra = simple.clone();
        extra.tracks.push(TrackEdit::neutral(2));
        assert!(fast_eligible(&extra), "neutral tracks stay stream-copied");
    }

    #[test]
    fn discord_bitrate_fits_the_size_cap() {
        let kbps = discord_video_kbps(22.5, 20);
        assert!(kbps > 3000 && kbps < 8000);
        let total_bits = (f64::from(kbps) + 128.0) * 1000.0 * 22.5;
        assert!(total_bits / 8.0 < 20_000_000.0);
        assert!(discord_video_kbps(3600.0, 20) == 120);
    }

    #[test]
    #[ignore = "runs ffmpeg on a generated file"]
    fn exports_segments_text_and_audio_filters_with_real_ffmpeg() -> Result<()> {
        let root = std::env::temp_dir()
            .join(format!("laqtah-project-export-{}", laqtah_storage::storage::new_clip_id()));
        std::fs::create_dir_all(&root)?;
        let input = root.join("input.mp4");
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=640x360:rate=30:duration=6",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=6",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=48000:duration=6",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&input)
            .status()?;
        assert!(status.success(), "fixture ffmpeg failed");
        let info = media::probe("ffprobe", &input)?;
        let streams: Vec<u32> = info.audio_streams().iter().map(|stream| stream.index).collect();
        assert_eq!(streams.len(), 2);
        let mut model = EditModel {
            clip_id: "fixture".into(),
            trim_start: 0.0,
            trim_end: 6.0,
            tracks: vec![TrackEdit::neutral(streams[0]), TrackEdit::neutral(streams[1])],
            version: 1,
            segments: vec![EditSegment::new(1.0, 2.5), EditSegment::new(4.0, 6.0)],
            sources: Vec::new(),
            settings: Default::default(),
            texts: vec![TextOverlay {
                id: "t1".into(),
                text: "GG WP".into(),
                start: 0.5,
                end: 2.5,
                layer: 0,
                x: 0.5,
                y: 0.7,
                size: 0.09,
                color: "#ff7a45".into(),
                font: TextFont::Sans,
                weight: 700,
                outline: true,
                opacity: 1.0,
                keyframes: Vec::new(),
            }],
            graphics: Vec::new(),
            captions: Vec::new(),
            markers: Vec::new(),
            audio_detached: false,
            audio_clips: Vec::new(),
        };
        model.sync_trim_bounds();
        let dest = root.join("out.mp4");
        let seconds = export_project_cancellable(
            "ffmpeg",
            &input,
            &model,
            &ExportOptions::default(),
            &dest,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )?;
        assert!((seconds - 3.5).abs() < 0.4, "exported {seconds}s");
        let result = media::probe("ffprobe", &dest)?;
        assert_eq!(result.video_streams().len(), 1);
        assert_eq!(result.audio_streams().len(), 1);
        // Resolution cap scales the exported picture.
        let capped =
            ExportOptions { resolution: ExportResolution::P720, ..ExportOptions::default() };
        let dest_small = root.join("small.mp4");
        export_project_cancellable(
            "ffmpeg",
            &input,
            &model,
            &capped,
            &dest_small,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )?;
        let small = media::probe("ffprobe", &dest_small)?;
        let video = small.video_streams()[0];
        assert_eq!((video.width, video.height), (Some(640), Some(360)));
        // A simple neutral trim stream-copies quickly, keeping every audio stream.
        let mut simple = model.clone();
        simple.segments.clear();
        simple.trim_start = 1.0;
        simple.trim_end = 4.0;
        simple.texts.clear();
        simple.tracks = streams.iter().map(|stream| TrackEdit::neutral(*stream)).collect();
        let fast = ExportOptions { preset: ExportPreset::Fast, ..ExportOptions::default() };
        let dest_fast = root.join("fast.mp4");
        let fast_seconds = export_project_cancellable(
            "ffmpeg",
            &input,
            &simple,
            &fast,
            &dest_fast,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )?;
        assert!(fast_seconds > 0.5, "fast export produced {fast_seconds}s");

        // GIF output carries one video stream and no audio.
        let gif_options = ExportOptions {
            format: laqtah_contract::ExportFormat::Gif,
            resolution: ExportResolution::P720,
            ..ExportOptions::default()
        };
        let dest_gif = root.join("out.gif");
        let gif_seconds = export_project_cancellable(
            "ffmpeg",
            &input,
            &model,
            &gif_options,
            &dest_gif,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )?;
        assert!((gif_seconds - 3.5).abs() < 0.9, "gif duration {gif_seconds}");
        let gif = media::probe("ffprobe", &dest_gif)?;
        assert_eq!(gif.video_streams().len(), 1);
        assert!(gif.audio_streams().is_empty());
        // Multi-clip: an extra library source, a transition, colour grade, fades and 9:16
        // blurred fill all export in one pass.
        let other = root.join("other.mp4");
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=s=426x240:rate=30:duration=3",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=660:sample_rate=48000:duration=3",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&other)
            .status()?;
        assert!(status.success());
        let mut multi = model.clone();
        multi.sources = vec!["other".into()];
        multi.segments = vec![
            laqtah_contract::EditSegment {
                start: 1.0,
                end: 2.5,
                source: 0,
                gap_before: 0.0,
                speed: 1.0,
                reverse: false,
                transition: laqtah_contract::TransitionKind::Fade,
                transition_seconds: 0.6,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
            laqtah_contract::EditSegment {
                start: 0.5,
                end: 2.5,
                source: 1,
                gap_before: 0.0,
                speed: 1.0,
                reverse: false,
                transition: laqtah_contract::TransitionKind::None,
                transition_seconds: 0.5,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
        ];
        multi.settings.fade_in = 0.3;
        multi.settings.fade_out = 0.3;
        multi.settings.colour =
            laqtah_contract::ColourAdjust { brightness: 0.08, contrast: 0.12, saturation: 1.25 };
        multi.settings.aspect = laqtah_contract::FrameAspect::Portrait;
        multi.settings.background_blur = true;
        multi.texts[0].start = 0.4;
        multi.texts[0].end = 2.0;
        let dest_multi = root.join("multi.mp4");
        let multi_seconds = export_timeline_cancellable(
            "ffmpeg",
            &[input.clone(), other.clone()],
            &multi,
            &ExportOptions::default(),
            &dest_multi,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )?;
        assert!((multi_seconds - 3.5).abs() < 0.35, "multi duration {multi_seconds}");
        let result = media::probe("ffprobe", &dest_multi)?;
        assert_eq!(result.video_streams().len(), 1);
        assert_eq!(result.audio_streams().len(), 1);
        let video = result.video_streams()[0];
        assert!(
            video.width.unwrap_or(0) * 16 < video.height.unwrap_or(0) * 10,
            "portrait output: {video:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    #[ignore = "runs ffmpeg on a generated file"]
    fn exports_speed_reverse_graphics_and_captions_with_real_ffmpeg() -> Result<()> {
        let root = std::env::temp_dir()
            .join(format!("laqtah-project-advanced-{}", laqtah_storage::storage::new_clip_id()));
        std::fs::create_dir_all(&root)?;
        let input = root.join("input.mp4");
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=640x360:rate=30:duration=6",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=6",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&input)
            .status()?;
        assert!(status.success(), "fixture ffmpeg failed");
        let info = media::probe("ffprobe", &input)?;
        let streams: Vec<u32> = info.audio_streams().iter().map(|stream| stream.index).collect();
        let logo = root.join("logo.png");
        draw_shape_png(&logo, 160, 120, "#b09cff", ShapeKind::Ellipse, 0.0, 1.0)?;
        let mut model = EditModel {
            clip_id: "fixture".into(),
            trim_start: 0.0,
            trim_end: 6.0,
            tracks: vec![TrackEdit::neutral(streams[0])],
            version: 1,
            segments: vec![
                EditSegment {
                    start: 0.0,
                    end: 2.0,
                    source: 0,
                    gap_before: 0.0,
                    speed: 2.0,
                    reverse: false,
                    transition: laqtah_contract::TransitionKind::None,
                    transition_seconds: 0.5,
                    transform: Default::default(),
                    volume: 1.0,
                    fade_in: 0.0,
                    fade_out: 0.0,
                },
                EditSegment {
                    start: 0.0,
                    end: 1.0,
                    source: 0,
                    gap_before: 0.5,
                    speed: 1.0,
                    reverse: true,
                    transition: laqtah_contract::TransitionKind::Fade,
                    transition_seconds: 0.4,
                    transform: Default::default(),
                    volume: 1.0,
                    fade_in: 0.0,
                    fade_out: 0.0,
                },
                EditSegment {
                    start: 3.0,
                    end: 4.0,
                    source: 0,
                    gap_before: 0.0,
                    speed: 0.0,
                    reverse: false,
                    transition: laqtah_contract::TransitionKind::None,
                    transition_seconds: 0.5,
                    transform: Default::default(),
                    volume: 1.0,
                    fade_in: 0.0,
                    fade_out: 0.0,
                },
            ],
            sources: Vec::new(),
            settings: laqtah_contract::ClipSettings {
                fade_in: 0.2,
                fade_out: 0.2,
                colour: laqtah_contract::ColourAdjust {
                    brightness: 0.05,
                    contrast: 0.1,
                    saturation: 1.15,
                },
                aspect: laqtah_contract::FrameAspect::Portrait,
                background_blur: true,
                caption_style: Default::default(),
            },
            texts: vec![TextOverlay {
                id: "t1".into(),
                text: "GG".into(),
                start: 0.2,
                end: 2.8,
                layer: 0,
                x: 0.5,
                y: 0.25,
                size: 0.09,
                color: "#ff7a45".into(),
                font: TextFont::Sans,
                weight: 700,
                outline: true,
                opacity: 1.0,
                keyframes: Vec::new(),
            }],
            graphics: vec![
                GraphicOverlay {
                    id: "shape".into(),
                    kind: GraphicKind::Shape,
                    start: 0.2,
                    end: 2.4,
                    layer: 0,
                    x: 0.3,
                    y: 0.55,
                    width: 0.25,
                    height: 0.2,
                    opacity: 0.85,
                    color: "#5fd0b6".into(),
                    shape: ShapeKind::Rectangle,
                    path: String::new(),
                    sticker: "★".into(),
                    blur: 20.0,
                    radius: 0.2,
                },
                GraphicOverlay {
                    id: "sticker".into(),
                    kind: GraphicKind::Sticker,
                    start: 0.3,
                    end: 2.6,
                    layer: 0,
                    x: 0.75,
                    y: 0.3,
                    width: 0.2,
                    height: 0.2,
                    opacity: 1.0,
                    color: "#ffd166".into(),
                    shape: ShapeKind::Rectangle,
                    path: String::new(),
                    sticker: "★".into(),
                    blur: 20.0,
                    radius: 0.1,
                },
                GraphicOverlay {
                    id: "blur".into(),
                    kind: GraphicKind::BlurBox,
                    start: 0.4,
                    end: 2.2,
                    layer: 0,
                    x: 0.5,
                    y: 0.75,
                    width: 0.4,
                    height: 0.22,
                    opacity: 1.0,
                    color: "#ffffff".into(),
                    shape: ShapeKind::Rectangle,
                    path: String::new(),
                    sticker: "★".into(),
                    blur: 16.0,
                    radius: 0.1,
                },
                GraphicOverlay {
                    id: "image".into(),
                    kind: GraphicKind::Image,
                    start: 0.5,
                    end: 2.5,
                    layer: 0,
                    x: 0.72,
                    y: 0.62,
                    width: 0.24,
                    height: 0.24,
                    opacity: 0.9,
                    color: "#ffffff".into(),
                    shape: ShapeKind::Rectangle,
                    path: logo.to_string_lossy().into_owned(),
                    sticker: "★".into(),
                    blur: 20.0,
                    radius: 0.1,
                },
            ],
            captions: vec![laqtah_contract::CaptionCue {
                id: "cap".into(),
                start: 0.3,
                end: 2.7,
                text: "Caption over the edit".into(),
                layer: 0,
            }],
            markers: Vec::new(),
            audio_detached: false,
            audio_clips: Vec::new(),
        };
        model.sync_trim_bounds();
        assert!((model.duration() - 3.5).abs() < 1e-9);
        let dest = root.join("advanced.mp4");
        let seconds = export_project_cancellable(
            "ffmpeg",
            &input,
            &model,
            &ExportOptions::default(),
            &dest,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )?;
        assert!((seconds - 3.5).abs() < 0.5, "advanced export took {seconds}s");
        let result = media::probe("ffprobe", &dest)?;
        assert_eq!(result.video_streams().len(), 1);
        assert_eq!(result.audio_streams().len(), 1);
        let video = result.video_streams()[0];
        assert!(
            video.width.unwrap_or(0) * 16 < video.height.unwrap_or(0) * 10,
            "portrait output: {video:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn detached_audio_graph_uses_independent_clips_and_track_mutes() {
        let mut model = model();
        model.texts.clear();
        model.segments = vec![EditSegment::new(0.0, 20.0)];
        model.audio_detached = true;
        model.audio_clips = vec![
            laqtah_contract::AudioClip::new("a1", 0, 1, 0.0, 1.0, 3.0, 1.0, false),
            laqtah_contract::AudioClip::new("a2", 0, 1, 4.0, 6.0, 9.0, 1.0, false),
        ];
        let filter = build_filter(&model, &info(), None).unwrap();
        assert!(filter.contains("[0:1]asplit=2[aclip0_1_0][aclip0_1_1];"));
        assert!(filter.contains("atrim=start=1.000000000:end=3.000000000"));
        assert!(filter.contains("atrim=start=6.000000000:end=9.000000000"));
        assert!(filter.contains("adelay=4000:all=1"));
        assert!(filter.contains("amix=inputs=2:normalize=0"));
        model.tracks[0].muted = true;
        let muted = build_filter(&model, &info(), None).unwrap();
        assert!(muted.contains("anullsrc=r=48000:cl=stereo,atrim=duration=20.000000000"));
        assert!(!muted.contains("aclip0_1_0"));
    }
}
