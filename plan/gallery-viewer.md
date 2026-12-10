# Gallery and in-app viewing

## Task and composition

Find a saved replay, watch it without entering editing, then choose Edit deliberately.
Keep the shared recorder controls and status in the window and tray unchanged.

```text
Gallery: search + game/date/order filters
         count                         selection tools
         [16:9 preview] [16:9 preview] [16:9 preview]
         game           game           game
         date/time      date/time      date/time
         resolution/audio metadata (quiet text, not badge rows)
         View      […]  View      […]  View      […]

Viewer:  Back to clips       clip identity            Edit
         [              video stage                    ]
         [seek position                                 ]
         Play/Pause   -5s/+5s   time          Mute / Volume
```

The viewer is an in-window work area, not a custom modal. It gives the picture room while
retaining recorder controls. The app owns one clip session and its existing native transport;
viewer dismissal releases that session. Space plays/pauses, arrows seek, M mutes, Escape closes;
Tab reaches the Kit controls. Explicit navigation cancels stale open completions.

Use Rune buttons, dropdowns, checkboxes, sliders, toolbars and loading/error components.
Use the platform font; existing background/foreground, muted, border and secondary theme tokens
provide the palette. Only thumbnails/video carry raster colors. Repeated card gaps, titles,
metadata and controls align; no decorative panels or colored badge rows. Check light/dark,
minimum window size and larger base font. Retain the gallery filters and scroll state on return.

## Concrete rendering defects

- `img(String)` selects an embedded asset, not a local file. Pass a PathBuf instead.
- Label resets its own foreground; placing it inside a primary Tag paints light-on-light in dark
  mode. Ordinary metadata should not be primary badges in the first place.
- The default icon asset bundle is curated, not the full IconName catalogue. Use the Kit's
  AllAssets source so Film, Trash and the player controls actually exist.
- Thumbnail failures need per-clip feedback and a retry, not a permanently empty gray box.

## Playback library evaluation

`gpui-video-player` 0.1.3 is a concrete candidate for reducing transport work. Its `gpui-pre`
feature matches our 0.3.9 GPUI backend; it supplies a GStreamer player and video element, with
seeking, volume, speed and looping. The local GStreamer development runtime is 1.28.8. Its stock
playbin selects one audio stream rather than mixing all independent sources; initialization
starts Playing. An adoption must prove silent paused opening, independent-track/compatibility-mix
policy, error delivery and teardown before replacing Clip's audio-clocked editor transport.

`libmpv2` 6.0.0 is the alternative: mature playback, but a GPUI rendering bridge and track-mix
integration still need evaluation. No media dependency is added speculatively in this UI repair.
The viewer shares Clip's current player instead of inventing a second decoder/clock.

## Evidence required

Add real offscreen GPU pixel checks for disk thumbnails and bundled icons (no desktop capture),
headless pointer/keyboard tests for opening, selection, dismissal, seeking/muting and edit entry,
and quiet real-FFmpeg transport regressions. Run formatting, strict lint, scoped tests and build.
Live desktop focus and installed packaging remain separate gates.
