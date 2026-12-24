//! The hidden library catalog.
//!
//! Every Laqtah library owns a `.laqtah/` folder inside its root. `catalog.json` keeps clip
//! metadata, favorites and the identity hints needed to find a recording again after it was
//! renamed or moved outside the app. Videos themselves stay untouched.

use anyhow::{Context, Result, bail};
use laqtah_contract::ClipMetadata;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

/// Name of the hidden metadata folder inside the library root.
pub const META_DIR: &str = ".laqtah";
/// Catalog file inside [`META_DIR`].
pub const CATALOG_FILE: &str = "catalog.json";
/// Current on-disk catalog schema version.
pub const CATALOG_VERSION: u32 = 1;
/// Size of each sampled content chunk used by the fallback fingerprint.
const SAMPLE_BYTES: u64 = 256 * 1024;

/// A cheap content identifier for relinking after the filesystem identity changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub bytes: u64,
    pub sample_hash: String,
}

/// One clip entry in `.laqtah/catalog.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipRecord {
    /// Path relative to the library root, always stored with `/` separators.
    pub path: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<Fingerprint>,
    pub metadata: ClipMetadata,
}

/// The library catalog.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub clips: BTreeMap<String, ClipRecord>,
}

fn default_version() -> u32 {
    CATALOG_VERSION
}

impl Default for Catalog {
    fn default() -> Self {
        Self { version: CATALOG_VERSION, clips: BTreeMap::new() }
    }
}

impl Catalog {
    /// Folder holding the catalog and edits.
    pub fn dir(root: &Path) -> PathBuf {
        root.join(META_DIR)
    }

    /// Path of `catalog.json` for a library root.
    pub fn path(root: &Path) -> PathBuf {
        Self::dir(root).join(CATALOG_FILE)
    }

    /// Loads the catalog; a missing file is an empty catalog.
    pub fn load(root: &Path) -> Result<Self> {
        let path = Self::path(root);
        if !path.is_file() {
            return Ok(Self::default());
        }
        let mut catalog: Self = laqtah_storage::storage::read_json(&path)
            .with_context(|| format!("Failed to read the library catalog {}", path.display()))?;
        if catalog.version > CATALOG_VERSION {
            bail!("The library catalog {} was made by a newer Laqtah version", path.display());
        }
        catalog.version = CATALOG_VERSION;
        for (id, record) in &mut catalog.clips {
            if record.metadata.clip_id.is_empty() {
                record.metadata.clip_id = id.clone();
            }
        }
        Ok(catalog)
    }

    /// Writes the catalog atomically and makes sure the hidden folder exists.
    pub fn save(&self, root: &Path) -> Result<()> {
        let dir = Self::dir(root);
        std::fs::create_dir_all(dir.join("editor"))
            .with_context(|| format!("failed to create {}", dir.display()))?;
        let _ = std::fs::create_dir_all(dir.join("covers"));
        hide_metadata_dir(&dir);
        laqtah_storage::storage::write_json(&Self::path(root), self)
    }
}

/// Hides `.laqtah/` on Windows; Unix hides it by the leading dot.
#[cfg(windows)]
fn hide_metadata_dir(dir: &Path) {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_FLAGS_AND_ATTRIBUTES, SetFileAttributesW,
    };
    use windows::core::HSTRING;
    let wide = HSTRING::from(dir);
    // Best effort: the catalog still works when Explorer shows the folder.
    unsafe {
        let _ = SetFileAttributesW(&wide, FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_HIDDEN.0));
    }
}

#[cfg(not(windows))]
fn hide_metadata_dir(_dir: &Path) {}

/// Path relative to the library root, stored with forward slashes.
pub fn relative_path(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_string()),
            _ => return None,
        }
    }
    if parts.is_empty() { None } else { Some(parts.join("/")) }
}

/// Resolves a catalog path under the library root, rejecting escapes.
pub fn resolve_path(root: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() || Path::new(relative).is_absolute() {
        return None;
    }
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

/// The OS file identity that survives renames on the same filesystem.
#[cfg(unix)]
pub fn file_id_of(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(path).ok()?;
    Some(format!("unix:{}:{}", metadata.dev(), metadata.ino()))
}

/// The OS file identity that survives renames on the same volume.
#[cfg(windows)]
pub fn file_id_of(path: &Path) -> Option<String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let file = File::open(path).ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe {
        GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info).ok()?;
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Some(format!("win:{}:{index}", info.dwVolumeSerialNumber))
}

#[cfg(not(any(unix, windows)))]
pub fn file_id_of(_path: &Path) -> Option<String> {
    None
}

/// Samples the start, middle and end of a file into a BLAKE3 fingerprint.
///
/// Small files are hashed whole. This is only a relinking fallback: it never replaces the
/// stable clip id in the catalog.
pub fn fingerprint(path: &Path) -> Option<Fingerprint> {
    let mut file = File::open(path).ok()?;
    let bytes = file.metadata().ok()?.len();
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"laqtah-fingerprint-v1");
    hasher.update(&bytes.to_le_bytes());
    let mut buffer = vec![0u8; SAMPLE_BYTES as usize];
    if bytes <= SAMPLE_BYTES * 3 {
        let mut remaining = bytes;
        while remaining > 0 {
            let want = remaining.min(SAMPLE_BYTES) as usize;
            file.read_exact(&mut buffer[..want]).ok()?;
            hasher.update(&buffer[..want]);
            remaining -= want as u64;
        }
    } else {
        let offsets = [0, bytes / 2 - SAMPLE_BYTES / 2, bytes - SAMPLE_BYTES];
        for offset in offsets {
            file.seek(SeekFrom::Start(offset)).ok()?;
            file.read_exact(&mut buffer).ok()?;
            hasher.update(&offset.to_le_bytes());
            hasher.update(&buffer);
        }
    }
    Some(Fingerprint { bytes, sample_hash: hasher.finalize().to_hex().to_string() })
}

/// Finds the library root owning a recording by looking for `.laqtah/catalog.json`.
pub fn catalog_root_for(video: &Path) -> Option<PathBuf> {
    let start = video.parent()?;
    for ancestor in start.ancestors() {
        if ancestor.as_os_str().is_empty() {
            break;
        }
        if ancestor.join(META_DIR).join(CATALOG_FILE).is_file() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

/// Reads the metadata of a recording from the catalog that owns it.
pub fn metadata_in_catalog(video: &Path) -> Option<ClipMetadata> {
    let root = catalog_root_for(video)?;
    let relative = relative_path(&root, video)?;
    let catalog = Catalog::load(&root).ok()?;
    catalog
        .clips
        .values()
        .find(|record| record.path == relative)
        .map(|record| record.metadata.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_round_trip_and_reject_escapes() {
        let root = Path::new("/tmp/library");
        let path = root.join("Valorant").join("ace.mp4");
        let relative = relative_path(root, &path).expect("relative");
        assert_eq!(relative, "Valorant/ace.mp4");
        assert_eq!(resolve_path(root, &relative), Some(path));
        assert_eq!(resolve_path(root, "../outside.mp4"), None);
        assert_eq!(resolve_path(root, "/etc/passwd"), None);
        assert_eq!(resolve_path(root, "a//b.mp4"), None);
    }

    #[test]
    fn fingerprints_are_stable_and_distinguish_content() {
        let root = std::env::temp_dir()
            .join(format!("laqtah-fp-{}", laqtah_storage::storage::new_clip_id()));
        std::fs::create_dir_all(&root).unwrap();
        let one = root.join("one.mp4");
        let two = root.join("two.mp4");
        std::fs::write(&one, b"first recording").unwrap();
        std::fs::write(&two, b"second recording").unwrap();
        let first = fingerprint(&one).expect("fingerprint");
        let again = fingerprint(&one).expect("fingerprint again");
        let other = fingerprint(&two).expect("other fingerprint");
        assert_eq!(first, again);
        assert_ne!(first.sample_hash, other.sample_hash);
        assert_eq!(first.bytes, 15);
        let _ = std::fs::remove_dir_all(root);
    }
}
