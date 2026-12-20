//! The Rune page and component tokens for the user's appearance choices.
//!
//! The window draws with two layers of design tokens: `tok::Theme` fills the page and the app's
//! own surfaces, and `rune_kit::Kit` styles every control. Neutral uses Rune's built-ins,
//! OpenCode uses its theme crate, and Palette derives both from three seed colours.
//!
//! Kits and page themes are built once per appearance, theme choice, palette preset and blend
//! mode, then shared. A frame only looks the cached values up, so changing between pages never
//! allocates a kit.

use laqtah_storage::appearance::{AppearancePreferences, PalettePreset, ThemeChoice};
use rune::tok;
use rune_kit::{Kit, PaletteSeed};
use std::sync::OnceLock;

/// The page tokens and component kit for one render.
#[derive(Clone, Copy, Debug)]
pub struct ThemeAssets {
    pub page: &'static tok::Theme,
    pub kit: &'static Kit,
}

struct Cached {
    page: tok::Theme,
    kit: Kit,
}

/// Resolves the cached page tokens and kit for one appearance.
pub fn assets(preferences: &AppearancePreferences, dark: bool) -> ThemeAssets {
    match preferences.theme {
        ThemeChoice::OpenCode => ThemeAssets {
            page: opencode_page(dark),
            // The theme crate keys its kits by appearance and blend mode.
            kit: rune_theme_opencode::kit(dark),
        },
        ThemeChoice::Neutral => {
            let cached = &neutral()[usize::from(dark)];
            ThemeAssets { page: &cached.page, kit: &cached.kit }
        }
        ThemeChoice::Palette => {
            let cached = palette(preferences.palette, dark);
            ThemeAssets { page: &cached.page, kit: &cached.kit }
        }
    }
}

/// The native window appearance that keeps system title bars, menus and dialogs in step with
/// the page.
pub fn color_scheme(mode: laqtah_storage::appearance::AppearanceMode) -> rune::ColorScheme {
    match mode {
        laqtah_storage::appearance::AppearanceMode::System => rune::ColorScheme::System,
        laqtah_storage::appearance::AppearanceMode::Light => rune::ColorScheme::Light,
        laqtah_storage::appearance::AppearanceMode::Dark => rune::ColorScheme::Dark,
    }
}

/// `Kit::neutral` and Rune's core tokens, built at most once per appearance.
fn neutral() -> &'static [Cached; 2] {
    static NEUTRAL: OnceLock<[Cached; 2]> = OnceLock::new();
    NEUTRAL.get_or_init(|| {
        std::array::from_fn(|index| {
            let dark = index == 1;
            Cached { page: tok::theme(dark), kit: Kit::neutral(dark) }
        })
    })
}

/// The OpenCode page tokens, keyed by appearance and blend mode like the theme's kit.
///
/// `Kit::c` carries the same semantic OpenCode tokens, so the page's `bg`/`card`/`text` colours
/// come from `background-base`, `surface-raised-stronger-non-alpha`, `v2-text-text-*` and the
/// border/overlay tokens the kit maps. Shadows come from the theme's elevation layers rather
/// than a second hand-written list.
fn opencode_page(dark: bool) -> &'static tok::Theme {
    static PAGES: OnceLock<[[tok::Theme; 2]; 2]> = OnceLock::new();
    let srgb = usize::from(rune::theme::blends_srgb());
    &PAGES.get_or_init(|| {
        std::array::from_fn(|blend| {
            std::array::from_fn(|index| {
                rune::theme::with_blend(blend == 1, || {
                    page_from_kit(rune_theme_opencode::kit(index == 1))
                })
            })
        })
    })[srgb][usize::from(dark)]
}

/// A palette kit and its page tokens, keyed by preset, appearance and blend mode.
fn palette(preset: PalettePreset, dark: bool) -> &'static Cached {
    static PALETTE: OnceLock<[Cached; 12]> = OnceLock::new();
    let srgb = usize::from(rune::theme::blends_srgb());
    let index = srgb * 6 + preset as usize * 2 + usize::from(dark);
    &PALETTE.get_or_init(|| {
        std::array::from_fn(|index| {
            let blend = index / 6;
            let preset = PalettePreset::ALL[(index % 6) / 2];
            let dark = index % 2 == 1;
            rune::theme::with_blend(blend == 1, || {
                let kit = Kit::from_palette(seed(preset, dark));
                let page = page_from_kit(&kit);
                Cached { page, kit }
            })
        })
    })[index]
}

/// The three seed colours for a preset and appearance. Each seed's foreground is lighter than
/// its background in dark mode and darker in light mode, as `Kit::from_palette` expects.
fn seed(preset: PalettePreset, dark: bool) -> PaletteSeed {
    let (bg, fg, accent) = match (preset, dark) {
        // Ember: warm charcoal with a coral accent.
        (PalettePreset::Ember, true) => ("#17100c", "#f6e9e1", "#ff7a45"),
        (PalettePreset::Ember, false) => ("#fbf4ef", "#2a1a12", "#d94f1f"),
        // Ocean: deep blue with a cool sky accent.
        (PalettePreset::Ocean, true) => ("#07131a", "#e3f4fc", "#38bdf8"),
        (PalettePreset::Ocean, false) => ("#eef8fd", "#0b2533", "#0369a1"),
        // Forest: green-black with a leaf accent.
        (PalettePreset::Forest, true) => ("#0b130e", "#e8f4ea", "#4ade80"),
        (PalettePreset::Forest, false) => ("#f1f9f2", "#11261a", "#15803d"),
    };
    let color = |value: &str| {
        rune::color::hex(value).unwrap_or_else(|| panic!("invalid palette colour {value}"))
    };
    PaletteSeed { bg: color(bg), fg: color(fg), accent: color(accent) }
}

/// Page tokens from a kit's semantic palette. The mapping keeps the page and every app surface
/// on the same token set as the controls:
///
/// | `tok::Theme` | Kit token |
/// | --- | --- |
/// | `bg` | `page` (`background-base` in OpenCode) |
/// | `card` | `surface_raised` (`surface-raised-stronger-non-alpha`) |
/// | `card_border` | `border_base` (`v2-border-border-base`) |
/// | `text` / `text_secondary` | `text_base` / `text_muted` |
/// | `separator` | `border_muted` (`v2-border-border-muted`) |
/// | `control_track` / `control_off` | `layer_02` / `layer_03` |
/// | `indicator` | `icon_muted` |
/// | `knob` | `knob` (`v2-grey-200`) |
/// | `hover` / `press` | `hover` / `pressed` overlay tokens |
/// | `shadow*` / `edge` / `knob_shadow` | the kit's elevation and border layers |
fn page_from_kit(kit: &Kit) -> tok::Theme {
    let shadow = first_shadow(&kit.elevation.overlay)
        .or_else(|| first_shadow(&kit.elevation.floating))
        .unwrap_or_else(|| rune::Color::BLACK.alpha(if kit.dark { 0.42 } else { 0.16 }));
    let shadow_soft = first_shadow(&kit.elevation.md)
        .or_else(|| first_shadow(&kit.elevation.raised))
        .unwrap_or(shadow);
    let edge = first_shadow(&kit.elevation.elements).unwrap_or(kit.c.border_base);
    let knob_shadow = first_shadow(&kit.elevation.knob).unwrap_or(shadow_soft);
    tok::Theme {
        bg: kit.c.page,
        card: kit.c.surface_raised,
        card_border: kit.c.border_base,
        text: kit.c.text_base,
        text_secondary: kit.c.text_muted,
        separator: kit.c.border_muted,
        control_track: kit.c.layer_02,
        control_off: kit.c.layer_03,
        indicator: kit.c.icon_muted,
        knob: kit.c.knob,
        hover: kit.c.hover,
        press: kit.c.pressed,
        shadow,
        shadow_soft,
        edge,
        knob_shadow,
    }
}

fn first_shadow(layers: &[rune::Shadow]) -> Option<rune::Color> {
    layers.iter().find(|shadow| !shadow.inset && shadow.blur > 0.0).map(|shadow| shadow.color)
}

#[cfg(test)]
mod tests {
    use super::*;
    use laqtah_storage::appearance::{AppearanceMode, MotionChoice};

    fn preferences(theme: ThemeChoice, palette: PalettePreset) -> AppearancePreferences {
        AppearancePreferences {
            appearance: AppearanceMode::System,
            theme,
            palette,
            motion: MotionChoice::System,
        }
    }

    #[test]
    fn neutral_uses_rune_tokens_and_kit_for_both_appearances() {
        for dark in [false, true] {
            let assets = assets(&preferences(ThemeChoice::Neutral, PalettePreset::Ember), dark);
            let tokens = tok::theme(dark);
            assert_eq!(assets.page.bg, tokens.bg);
            assert_eq!(assets.page.card, tokens.card);
            assert_eq!(assets.page.text, tokens.text);
            assert_eq!(assets.kit.dark, dark);
            assert_eq!(assets.kit.c.page, tokens.bg);
        }
    }

    #[test]
    fn opencode_page_tokens_use_the_opencode_theme() {
        for dark in [false, true] {
            let assets = assets(&preferences(ThemeChoice::OpenCode, PalettePreset::Ember), dark);
            let opencode = rune_theme_opencode::theme(dark);
            assert_eq!(assets.page.bg, opencode.color("background-base"));
            assert_eq!(
                assets.page.card,
                opencode.color("surface-raised-stronger-non-alpha"),
                "cards use the raised surface, not the page"
            );
            assert_eq!(assets.page.text, opencode.color("v2-text-text-base"));
            assert_eq!(assets.page.text_secondary, opencode.color("v2-text-text-muted"));
            assert_eq!(assets.page.separator, opencode.color("v2-border-border-muted"));
            assert_eq!(assets.page.control_track, opencode.color("v2-background-bg-layer-02"));
            assert_eq!(assets.page.hover, opencode.color("v2-overlay-simple-overlay-hover"));
            assert_eq!(assets.page.press, opencode.color("v2-overlay-simple-overlay-pressed"));
            assert_eq!(assets.kit.dark, dark);
            assert_eq!(assets.kit.c.page, opencode.color("background-base"));
        }
    }

    #[test]
    fn palettes_produce_distinct_light_and_dark_pages_and_kits() {
        let ember_dark = assets(&preferences(ThemeChoice::Palette, PalettePreset::Ember), true);
        let ocean_dark = assets(&preferences(ThemeChoice::Palette, PalettePreset::Ocean), true);
        let ember_light = assets(&preferences(ThemeChoice::Palette, PalettePreset::Ember), false);
        assert!(ember_dark.kit.dark);
        assert!(!ember_light.kit.dark);
        assert_ne!(ember_dark.page.bg, ocean_dark.page.bg, "each preset seeds its own page");
        assert_ne!(ember_dark.page.bg, ember_light.page.bg, "light and dark differ");
        assert_ne!(ember_dark.kit.c.bg_accent, ocean_dark.kit.c.bg_accent);
        assert_eq!(ember_dark.page.text, seed(PalettePreset::Ember, true).fg);
        assert_eq!(ember_light.page.text, seed(PalettePreset::Ember, false).fg);
        assert_eq!(ember_dark.page.card.a, 1.0);
        assert_eq!(ember_light.page.card.a, 1.0);
    }

    #[test]
    fn cached_assets_are_shared_between_frames() {
        let forest = preferences(ThemeChoice::Palette, PalettePreset::Forest);
        let first = assets(&forest, true);
        let second = assets(&forest, true);
        assert!(std::ptr::eq(first.page, second.page));
        assert!(std::ptr::eq(first.kit, second.kit));

        let neutral = preferences(ThemeChoice::Neutral, PalettePreset::Forest);
        assert!(std::ptr::eq(assets(&neutral, true).kit, assets(&neutral, true).kit));
    }

    #[test]
    fn color_scheme_matches_each_appearance_choice() {
        assert_eq!(color_scheme(AppearanceMode::System), rune::ColorScheme::System);
        assert_eq!(color_scheme(AppearanceMode::Light), rune::ColorScheme::Light);
        assert_eq!(color_scheme(AppearanceMode::Dark), rune::ColorScheme::Dark);
    }

    #[test]
    fn different_palettes_keep_their_own_cards() {
        let ember = assets(&preferences(ThemeChoice::Palette, PalettePreset::Ember), true);
        let ocean = assets(&preferences(ThemeChoice::Palette, PalettePreset::Ocean), true);
        assert_ne!(ember.page.card, ocean.page.card);
        assert_ne!(ember.kit.c.surface_raised, ocean.kit.c.surface_raised);
    }
}
