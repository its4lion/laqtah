//! Interface appearance preferences stored under `[appearance]` in `config.toml`.

use crate::config_file;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Follow the operating system, or force one native appearance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    #[default]
    System,
    Light,
    Dark,
}

impl AppearanceMode {
    pub const ALL: [AppearanceMode; 3] = [Self::System, Self::Light, Self::Dark];
    pub const LABELS: [&'static str; 3] = ["System", "Light", "Dark"];

    pub fn label(self) -> &'static str {
        Self::LABELS[self as usize]
    }

    /// Whether the window should draw dark for the given operating-system preference.
    pub fn dark(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

/// The component and page theme used by the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    OpenCode,
    Neutral,
    Palette,
}

impl ThemeChoice {
    pub const ALL: [ThemeChoice; 3] = [Self::OpenCode, Self::Neutral, Self::Palette];
    pub const LABELS: [&'static str; 3] = ["OpenCode", "Neutral", "Palette"];

    pub fn label(self) -> &'static str {
        Self::LABELS[self as usize]
    }
}

/// The seed colours used when [`ThemeChoice::Palette`] is active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PalettePreset {
    #[default]
    Ember,
    Ocean,
    Forest,
}

impl PalettePreset {
    pub const ALL: [PalettePreset; 3] = [Self::Ember, Self::Ocean, Self::Forest];
    pub const LABELS: [&'static str; 3] = ["Ember", "Ocean", "Forest"];

    pub fn label(self) -> &'static str {
        Self::LABELS[self as usize]
    }
}

/// Whether to follow the system's reduce-motion setting, or force motion on or off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MotionChoice {
    #[default]
    System,
    Full,
    Reduced,
}

impl MotionChoice {
    pub const ALL: [MotionChoice; 3] = [Self::System, Self::Full, Self::Reduced];
    pub const LABELS: [&'static str; 3] = ["System", "Full", "Reduced"];

    pub fn label(self) -> &'static str {
        Self::LABELS[self as usize]
    }

    /// Whether motion should be reduced, given the operating-system preference.
    pub fn reduced(self, system_reduced: bool) -> bool {
        match self {
            Self::System => system_reduced,
            Self::Full => false,
            Self::Reduced => true,
        }
    }
}

/// The window's persisted appearance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearancePreferences {
    pub appearance: AppearanceMode,
    pub theme: ThemeChoice,
    pub palette: PalettePreset,
    pub motion: MotionChoice,
}

impl AppearancePreferences {
    /// Reads the window's preferences. A missing or damaged file yields the defaults.
    pub fn load() -> Self {
        config_file::load().map_or_else(|_| Self::default(), |config| config.appearance)
    }

    /// Writes the preferences atomically. A failure is not fatal for the current window.
    pub fn save(&self) {
        if let Err(error) = config_file::update(|config| {
            config.appearance = *self;
            Ok(())
        }) {
            eprintln!("The appearance preferences were not saved: {error:#}");
        }
    }

    /// Reads from an explicit configuration directory, for tests and callers that own the root.
    pub fn load_from(root: &Path) -> Self {
        config_file::load_from(root).map_or_else(|_| Self::default(), |config| config.appearance)
    }

    /// Writes to an explicit configuration directory, creating it when needed.
    pub fn save_to(&self, root: &Path) -> anyhow::Result<()> {
        config_file::update_in(root, |config| {
            config.appearance = *self;
            Ok(())
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_defaults_follow_the_system_with_the_opencode_theme() {
        let preferences = AppearancePreferences::default();
        assert_eq!(preferences.appearance, AppearanceMode::System);
        assert_eq!(preferences.theme, ThemeChoice::OpenCode);
        assert_eq!(preferences.palette, PalettePreset::Ember);
        assert_eq!(preferences.motion, MotionChoice::System);
        assert!(preferences.appearance.dark(true));
        assert!(!preferences.appearance.dark(false));
        assert!(preferences.motion.reduced(true));
        assert!(!preferences.motion.reduced(false));
    }

    #[test]
    fn appearance_preferences_survive_a_round_trip_in_config_toml() {
        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        let preferences = AppearancePreferences {
            appearance: AppearanceMode::Dark,
            theme: ThemeChoice::Palette,
            palette: PalettePreset::Ocean,
            motion: MotionChoice::Reduced,
        };
        preferences.save_to(&root).unwrap();
        assert_eq!(AppearancePreferences::load_from(&root), preferences);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_or_partial_config_keeps_sensible_defaults() {
        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        assert_eq!(AppearancePreferences::load_from(&root), AppearancePreferences::default());

        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(config_file::FILE), "[appearance]\ntheme = \"neutral\"\n")
            .unwrap();
        let loaded = AppearancePreferences::load_from(&root);
        assert_eq!(loaded.theme, ThemeChoice::Neutral);
        assert_eq!(loaded.appearance, AppearanceMode::System);
        assert_eq!(loaded.motion, MotionChoice::System);

        std::fs::write(root.join(config_file::FILE), "not toml = [").unwrap();
        assert_eq!(AppearancePreferences::load_from(&root), AppearancePreferences::default());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn forced_modes_ignore_the_system_and_motion_maps_each_choice() {
        assert!(!AppearanceMode::Light.dark(true));
        assert!(AppearanceMode::Dark.dark(false));
        assert!(AppearanceMode::System.dark(true));
        assert!(!AppearanceMode::System.dark(false));
        assert!(MotionChoice::Reduced.reduced(false));
        assert!(!MotionChoice::Full.reduced(true));
        assert!(MotionChoice::System.reduced(true));
        assert!(!MotionChoice::System.reduced(false));
        assert_eq!(AppearanceMode::ALL.map(AppearanceMode::label), AppearanceMode::LABELS);
        assert_eq!(ThemeChoice::ALL.map(ThemeChoice::label), ThemeChoice::LABELS);
        assert_eq!(PalettePreset::ALL.map(PalettePreset::label), PalettePreset::LABELS);
        assert_eq!(MotionChoice::ALL.map(MotionChoice::label), MotionChoice::LABELS);
    }
}
