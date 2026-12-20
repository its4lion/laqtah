//! Release notes bundled with the binary.
//!
//! Stable builds read their own `docs/releases/<version>.md` page, which is also the source for
//! their GitHub release and update manifest. Dev builds get their changes from `dev-notes.json`
//! over the feed instead of a bundled page.

use laqtah_contract::UpdateChannel;

mod bundled {
    include!(concat!(env!("OUT_DIR"), "/release_notes.rs"));
}

/// The stable release notes bundled for a running build. Dev builds have no bundled page.
pub fn bundled_notes(version: &str, channel: UpdateChannel) -> String {
    if channel != UpdateChannel::Stable {
        return String::new();
    }
    let version = version.trim();
    let version =
        version.strip_prefix('v').or_else(|| version.strip_prefix('V')).unwrap_or(version);
    bundled::RELEASE_NOTES
        .iter()
        .find_map(|(name, text)| (*name == version).then_some(*text))
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stable_build_reads_its_release_page() {
        let notes = bundled_notes("0.1.0", UpdateChannel::Stable);
        assert!(notes.contains("Laqtah 0.1.0"));
        assert!(notes.contains("Highlights"));
        assert_eq!(bundled_notes("v0.1.0", UpdateChannel::Stable), notes);
    }

    #[test]
    fn dev_builds_get_their_notes_from_the_dev_notes_feed() {
        assert!(bundled_notes("0.1.0", UpdateChannel::Dev).is_empty());
        assert!(bundled_notes("0.0.0-dev-5", UpdateChannel::Dev).is_empty());
    }

    #[test]
    fn a_missing_release_page_is_empty_not_the_next_release() {
        assert!(bundled_notes("9.9.9", UpdateChannel::Stable).is_empty());
        assert!(bundled_notes("", UpdateChannel::Stable).is_empty());
    }

    #[test]
    fn the_bundled_release_notes_cover_this_build() {
        let notes = bundled_notes(env!("CARGO_PKG_VERSION"), UpdateChannel::Stable);
        assert!(!notes.trim().is_empty(), "docs/releases needs a page for this version");
    }
}
