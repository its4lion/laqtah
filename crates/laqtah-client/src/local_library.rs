//! Read-only access to saved clips when the recorder cannot be reached.

use anyhow::Result;
use laqtah_contract::Reply;
use laqtah_media::{editor, library};
use std::path::Path;

/// Reads the configured library and any existing thumbnails without changing disk contents.
pub fn read() -> Result<Vec<Reply>> {
    let library = library::Library::new(library::Library::default_root());
    let clips = library.scan()?;
    let cache = editor::editor_cache_dir().ok();
    let stored = laqtah_storage::settings::StoredSettings::load();
    let mut replies = vec![Reply::Library {
        root: library.root().to_string_lossy().into_owned(),
        used_bytes: Some(library.disk_usage()),
        free_bytes: library::free_bytes(library.root()),
        limit_bytes: Some(
            stored.as_ref().map_or(0, |settings| u64::from(settings.keep_gb) * 1024 * 1024 * 1024),
        ),
        trash_retention_days: stored
            .as_ref()
            .map_or(laqtah_contract::DEFAULT_TRASH_RETENTION_DAYS, |settings| {
                settings.trash_retention_days
            }),
    }];
    let thumbnails = clips.iter().filter_map(|clip| {
        let path =
            library::covers_of(Path::new(&clip.path), &clip.clip_id).pop().or_else(|| {
                let hash = library::id_hash(&clip.clip_id);
                let cached = cache.as_ref()?.join(format!("thumb-{hash:x}.png"));
                cached.is_file().then_some(cached)
            })?;
        Some(Reply::Thumbnail {
            clip_id: clip.clip_id.clone(),
            path: path.to_string_lossy().into_owned(),
        })
    });
    replies.extend(thumbnails);
    replies.push(Reply::Clips { clips });
    Ok(replies)
}
