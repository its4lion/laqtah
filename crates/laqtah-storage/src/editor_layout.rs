//! Editor workspace layout preferences stored under `[editor_layout]` in `config.toml`.

use crate::config_file;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Default width of the editor's left assets panel.
pub const DEFAULT_ASSETS_WIDTH: f32 = 500.0;
/// Default width of the editor's right inspector.
pub const DEFAULT_INSPECTOR_WIDTH: f32 = 320.0;
/// Default timeline deck height. Zero means auto-fit to the tracks with a little breathing room.
pub const DEFAULT_TIMELINE_HEIGHT: f32 = 0.0;

/// The user's persisted editor panel sizes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EditorLayoutPreferences {
    pub assets_width: f32,
    pub inspector_width: f32,
    pub timeline_height: f32,
}

impl Default for EditorLayoutPreferences {
    fn default() -> Self {
        Self {
            assets_width: DEFAULT_ASSETS_WIDTH,
            inspector_width: DEFAULT_INSPECTOR_WIDTH,
            timeline_height: DEFAULT_TIMELINE_HEIGHT,
        }
    }
}

impl EditorLayoutPreferences {
    /// Reads the editor layout. A missing or damaged file yields the defaults.
    pub fn load() -> Self {
        config_file::load().map_or_else(|_| Self::default(), |config| config.editor_layout)
    }

    /// Writes the layout atomically. A failure is not fatal for the current window.
    pub fn save(&self) {
        if let Err(error) = config_file::update(|config| {
            config.editor_layout = *self;
            Ok(())
        }) {
            eprintln!("The editor layout was not saved: {error:#}");
        }
    }

    /// Reads from an explicit configuration directory, for tests and callers that own the root.
    pub fn load_from(root: &Path) -> Self {
        config_file::load_from(root).map_or_else(|_| Self::default(), |config| config.editor_layout)
    }

    /// Writes to an explicit configuration directory, creating it when needed.
    pub fn save_to(&self, root: &Path) -> anyhow::Result<()> {
        config_file::update_in(root, |config| {
            config.editor_layout = *self;
            Ok(())
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_layout_defaults_leave_room_for_the_preview() {
        let layout = EditorLayoutPreferences::default();
        assert_eq!(layout.assets_width, 500.0);
        assert_eq!(layout.inspector_width, 320.0);
        assert_eq!(layout.timeline_height, 0.0);
    }

    #[test]
    fn editor_layout_survives_a_round_trip_in_config_toml() {
        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        let layout = EditorLayoutPreferences {
            assets_width: 410.0,
            inspector_width: 320.0,
            timeline_height: 360.0,
        };
        layout.save_to(&root).unwrap();
        assert_eq!(EditorLayoutPreferences::load_from(&root), layout);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_or_damaged_editor_layout_uses_defaults() {
        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        assert_eq!(EditorLayoutPreferences::load_from(&root), EditorLayoutPreferences::default());
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(config_file::FILE), "[editor_layout]\nassets_width = 400.0\n")
            .unwrap();
        let partial = EditorLayoutPreferences::load_from(&root);
        assert_eq!(partial.assets_width, 400.0);
        assert_eq!(partial.inspector_width, DEFAULT_INSPECTOR_WIDTH);
        assert_eq!(partial.timeline_height, DEFAULT_TIMELINE_HEIGHT);

        std::fs::write(root.join(config_file::FILE), "not toml = [").unwrap();
        assert_eq!(EditorLayoutPreferences::load_from(&root), EditorLayoutPreferences::default());
        std::fs::remove_dir_all(root).unwrap();
    }
}
