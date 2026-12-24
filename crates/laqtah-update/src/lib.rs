//! Notify-only update checks.
//!
//! The updater never downloads, installs or restarts anything. It reads one release manifest from
//! an HTTPS feed (or a local file in tests), compares its version with this build, and reports a
//! newer release to the controller. All network activity stays here so the rest of the
//! application remains testable without a socket.

use anyhow::{Context, Result, bail};
use laqtah_contract::UpdateChannel;
use laqtah_storage::settings::UpdaterSettings;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

mod dev_notes;
mod notes;

pub use dev_notes::{DevNotes, changes_since, load_dev_notes, notes_for_build, parse_dev_notes};
pub use notes::bundled_notes;

/// A check runs at most once per day unless the person asks for one manually.
pub const CHECK_INTERVAL_SECONDS: u64 = 24 * 60 * 60;

/// How long a manifest request may take before it is abandoned.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The release manifest a build publishes next to its downloads.
///
/// Only `version` and `url` are required. `notes` is shown as plain text, never as HTML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The channel this release belongs to. A single-release feed defaults to stable.
    #[serde(default)]
    pub channel: UpdateChannel,
    /// The release version, for example `1.2.3`. A leading `v` is accepted.
    pub version: String,
    /// The HTTPS page or file a person should open to get the release.
    pub url: String,
    #[serde(default)]
    pub notes: String,
    /// Optional page with the full release or dev notes.
    #[serde(default)]
    pub notes_url: String,
    #[serde(default)]
    pub published_at: Option<String>,
    /// Optional integrity hash of the downloadable artifact.
    #[serde(default)]
    pub sha256: Option<String>,
}

/// A parsed feed document.
///
/// A feed may describe one release, or one release per channel. The per-channel form is what a
/// single feed URL publishes for both Stable and Dev.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum ManifestDocument {
    /// One release, valid only for the channel named in the manifest.
    Single(Manifest),
    /// One release per channel.
    Channels { releases: BTreeMap<UpdateChannel, Manifest> },
}

/// The newer release, with the manifest already validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    /// Normalized semantic version, without a leading `v`.
    pub version: String,
    pub url: String,
    pub notes: String,
    /// Optional page with the full release or dev notes.
    pub notes_url: String,
}

/// Why a check was requested. Manual checks ignore the daily interval but never run while busy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckTrigger {
    Automatic,
    Manual,
}

/// What the controller is doing while a check would run.
///
/// Update checks are network work with no deadline pressure, so they wait until every foreground
/// media job has finished. The fields are explicit instead of a single "busy" flag so tests can
/// cover each state the product promises to protect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Activity {
    pub recording: bool,
    pub saving: bool,
    pub exporting: bool,
    pub starting: bool,
}

impl Activity {
    /// True only when no recording, save, export or start is in flight.
    pub fn is_idle(self) -> bool {
        !(self.recording || self.saving || self.exporting || self.starting)
    }
}

/// Whether a check is allowed right now.
///
/// A feed must be configured and the application must be idle. Automatic checks additionally
/// require the `enabled` preference and the daily interval; a manual check still works when
/// automatic checks are off.
pub fn should_check(
    settings: &UpdaterSettings,
    now_unix: u64,
    activity: Activity,
    trigger: CheckTrigger,
) -> bool {
    !settings.feed_url.trim().is_empty()
        && activity.is_idle()
        && match trigger {
            CheckTrigger::Manual => true,
            CheckTrigger::Automatic => settings.enabled && automatic_check_due(settings, now_unix),
        }
}

/// Whether the daily automatic-check interval has elapsed.
pub fn automatic_check_due(settings: &UpdaterSettings, now_unix: u64) -> bool {
    settings
        .last_check_unix
        .is_none_or(|last| now_unix.saturating_sub(last) >= CHECK_INTERVAL_SECONDS)
}

/// Parses and validates a single-release manifest.
pub fn parse_manifest(json: &str) -> Result<Manifest> {
    match parse_manifest_document(json)? {
        ManifestDocument::Single(manifest) => {
            validate_manifest(&manifest)?;
            Ok(manifest)
        }
        ManifestDocument::Channels { .. } => {
            bail!("The update manifest lists several channels; read the document instead")
        }
    }
}

/// Parses either a single-release manifest or a per-channel release document.
pub fn parse_manifest_document(json: &str) -> Result<ManifestDocument> {
    serde_json::from_str(json).context("The update manifest is not valid JSON")
}

fn validate_manifest(manifest: &Manifest) -> Result<()> {
    if manifest.version.trim().is_empty() {
        bail!("The update manifest has no version");
    }
    normalize_version(&manifest.version)?;
    if manifest.url.trim().is_empty() {
        bail!("The update manifest has no release URL");
    }
    Ok(())
}

/// Reads a feed document from an HTTPS URL, or from a local file when the source is a path.
///
/// Local paths exist for tests and offline fixtures; a real release feed must be HTTPS.
pub fn load_manifest(source: &str) -> Result<ManifestDocument> {
    let body = load_text(source, "update manifest")?;
    parse_manifest_document(&body)
}

/// Reads text from HTTPS or a local file. Local paths are for tests and fixtures.
fn load_text(source: &str, what: &str) -> Result<String> {
    let source = source.trim();
    if source.is_empty() {
        bail!("No {what} is configured");
    }
    if let Some(url) = source.strip_prefix("http://") {
        bail!("{what} must use HTTPS, not {url}");
    }
    if source.starts_with("https://") {
        let response = ureq::get(source)
            .config()
            .timeout_global(Some(REQUEST_TIMEOUT))
            .https_only(true)
            .build()
            .call()
            .with_context(|| format!("Could not fetch the {what} from {source}"))?;
        response.into_body().read_to_string().with_context(|| format!("Could not read the {what}"))
    } else {
        let path = local_path(source);
        std::fs::read_to_string(&path)
            .with_context(|| format!("Could not read the {what} at {}", path.display()))
    }
}

/// Converts a local path or `file://` URL to a platform path.
///
/// A browser-style Windows URL is `file:///C:/feed/release.json`; the extra slash before the
/// drive letter is part of the URL, not the filesystem path.
fn local_path(source: &str) -> std::path::PathBuf {
    let raw = source.strip_prefix("file://").unwrap_or(source);
    #[cfg(windows)]
    let raw =
        raw.strip_prefix('/').filter(|rest| rest.as_bytes().get(1) == Some(&b':')).unwrap_or(raw);
    std::path::PathBuf::from(raw)
}

/// Fetches the configured feed and returns a newer release for the selected channel, if any.
pub fn check(settings: &UpdaterSettings, current_version: &str) -> Result<Option<AvailableUpdate>> {
    let document = load_manifest(&settings.feed_url)?;
    evaluate_document(document, settings, current_version)
}

/// The configured channel's `notes_url` from the release feed, without requiring an update.
pub fn channel_notes_url(settings: &UpdaterSettings) -> Result<String> {
    let document = load_manifest(&settings.feed_url)?;
    let manifest = match document {
        ManifestDocument::Single(manifest) if manifest.channel == settings.channel => manifest,
        ManifestDocument::Channels { releases } => {
            releases.get(&settings.channel).cloned().ok_or_else(|| {
                anyhow::anyhow!("The update feed has no {} release", settings.channel.label())
            })?
        }
        _ => bail!("The update feed has no {} release", settings.channel.label()),
    };
    validate_manifest(&manifest)?;
    Ok(manifest.notes_url)
}

/// Applies the channel, version and skip rules to a parsed feed document.
pub fn evaluate_document(
    document: ManifestDocument,
    settings: &UpdaterSettings,
    current_version: &str,
) -> Result<Option<AvailableUpdate>> {
    match document {
        ManifestDocument::Single(manifest) => {
            evaluate_manifest(manifest, settings, current_version)
        }
        ManifestDocument::Channels { releases } => match releases.get(&settings.channel) {
            Some(manifest) => {
                // The map key is authoritative; an entry does not repeat its channel.
                let mut manifest = manifest.clone();
                manifest.channel = settings.channel;
                evaluate_manifest(manifest, settings, current_version)
            }
            None => Ok(None),
        },
    }
}

/// Applies the channel, version and skip rules to one already parsed release.
pub fn evaluate_manifest(
    manifest: Manifest,
    settings: &UpdaterSettings,
    current_version: &str,
) -> Result<Option<AvailableUpdate>> {
    if manifest.channel != settings.channel {
        return Ok(None);
    }
    validate_manifest(&manifest)?;
    let current = normalize_version(current_version)
        .with_context(|| format!("This build reports an invalid version: {current_version}"))?;
    let remote = normalize_version(&manifest.version).with_context(|| {
        format!("The update manifest has an invalid version: {}", manifest.version)
    })?;
    let is_update = match settings.channel {
        UpdateChannel::Stable => remote > current,
        // Dev builds follow the channel's current build rather than comparing semver:
        // 0.0.0-dev-<run> is display text and may be lower than a stable version.
        UpdateChannel::Dev => remote != current,
    };
    if !is_update {
        return Ok(None);
    }
    if let Some(skipped) = settings.skipped_version.as_deref()
        && normalize_version(skipped).is_ok_and(|skipped| skipped == remote)
    {
        return Ok(None);
    }
    let url = manifest.url.trim();
    if !url.starts_with("https://") {
        bail!("The update manifest release URL must use HTTPS");
    }
    Ok(Some(AvailableUpdate {
        version: remote.to_string(),
        url: url.to_string(),
        notes: manifest.notes,
        notes_url: manifest.notes_url,
    }))
}

/// Normalizes a version string so `v1.2.3` and `1.2.3` compare as the same release.
pub fn normalize_version(raw: &str) -> Result<Version> {
    let raw = raw.trim();
    let raw = raw.strip_prefix('v').or_else(|| raw.strip_prefix('V')).unwrap_or(raw);
    Version::parse(raw).with_context(|| format!("Invalid version: {raw}"))
}

/// Checks that a feed entered by a person is a production-safe HTTPS URL.
pub fn validate_feed_url(feed: &str) -> Result<()> {
    let feed = feed.trim();
    if feed.is_empty() {
        return Ok(());
    }
    if !feed.starts_with("https://") {
        bail!("The update feed must be an HTTPS URL");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use laqtah_storage::settings::UpdaterSettings;

    fn settings() -> UpdaterSettings {
        UpdaterSettings {
            feed_url: "https://example.com/laqtah.json".into(),
            enabled: true,
            ..Default::default()
        }
    }

    fn manifest(version: &str) -> Manifest {
        Manifest {
            channel: UpdateChannel::Stable,
            version: version.into(),
            url: "https://example.com/laqtah".into(),
            notes: "Release notes".into(),
            notes_url: String::new(),
            published_at: Some("2026-12-10T00:00:00Z".into()),
            sha256: None,
        }
    }

    #[test]
    fn a_newer_version_is_an_update_and_same_or_older_is_ignored() {
        let settings = settings();
        let newer = evaluate_manifest(manifest("0.2.0"), &settings, "0.1.0").unwrap();
        assert_eq!(newer.map(|update| update.version), Some("0.2.0".into()));

        assert!(evaluate_manifest(manifest("0.1.0"), &settings, "0.1.0").unwrap().is_none());
        assert!(evaluate_manifest(manifest("0.0.9"), &settings, "0.1.0").unwrap().is_none());
    }

    #[test]
    fn a_leading_v_is_accepted_for_this_build_and_the_manifest() {
        let update = evaluate_manifest(manifest("v0.2.0"), &settings(), "v0.1.0").unwrap().unwrap();
        assert_eq!(update.version, "0.2.0");
        assert_eq!(normalize_version(" V1.2.3 ").unwrap().to_string(), "1.2.3");
    }

    #[test]
    fn dev_follows_the_current_channel_build_without_comparing_versions() {
        let mut dev = settings();
        dev.channel = UpdateChannel::Dev;
        let mut dev_manifest = manifest("0.0.0-dev-14");
        dev_manifest.channel = UpdateChannel::Dev;
        let update = evaluate_manifest(dev_manifest.clone(), &dev, "0.0.0-dev-13").unwrap();
        assert_eq!(update.map(|update| update.version), Some("0.0.0-dev-14".into()));

        // Same build is not offered again.
        assert!(evaluate_manifest(dev_manifest.clone(), &dev, "0.0.0-dev-14").unwrap().is_none());

        // A rollback or stable-to-dev switch still follows the channel's current build.
        let mut rollback = manifest("0.0.0-dev-12");
        rollback.channel = UpdateChannel::Dev;
        assert_eq!(
            evaluate_manifest(rollback, &dev, "0.0.0-dev-13").unwrap().map(|u| u.version),
            Some("0.0.0-dev-12".into())
        );
        assert_eq!(
            evaluate_manifest(dev_manifest, &dev, "0.1.0").unwrap().map(|u| u.version),
            Some("0.0.0-dev-14".into())
        );
    }

    #[test]
    fn stable_still_ignores_same_and_older_versions() {
        let stable = settings();
        assert!(evaluate_manifest(manifest("0.1.0"), &stable, "0.1.0").unwrap().is_none());
        assert!(evaluate_manifest(manifest("0.0.9"), &stable, "0.1.0").unwrap().is_none());
    }

    #[test]
    fn a_skipped_version_is_ignored_until_a_newer_one_appears() {
        let mut settings = settings();
        settings.skipped_version = Some("0.2.0".into());
        assert!(evaluate_manifest(manifest("0.2.0"), &settings, "0.1.0").unwrap().is_none());
        assert!(evaluate_manifest(manifest("v0.2.0"), &settings, "0.1.0").unwrap().is_none());
        let newer = evaluate_manifest(manifest("0.2.1"), &settings, "0.1.0").unwrap();
        assert_eq!(newer.map(|update| update.version), Some("0.2.1".into()));
    }

    #[test]
    fn automatic_checks_wait_a_day_but_manual_checks_do_not() {
        let now = 1_800_000_000;
        let mut settings = settings();
        settings.last_check_unix = Some(now - CHECK_INTERVAL_SECONDS + 1);
        assert!(!should_check(&settings, now, Activity::default(), CheckTrigger::Automatic));
        assert!(should_check(&settings, now, Activity::default(), CheckTrigger::Manual));

        settings.last_check_unix = Some(now - CHECK_INTERVAL_SECONDS);
        assert!(should_check(&settings, now, Activity::default(), CheckTrigger::Automatic));
    }

    #[test]
    fn no_check_runs_while_recording_saving_exporting_or_starting() {
        let now = 1_800_000_000;
        let settings = settings();
        for activity in [
            Activity { recording: true, ..Activity::default() },
            Activity { saving: true, ..Activity::default() },
            Activity { exporting: true, ..Activity::default() },
            Activity { starting: true, ..Activity::default() },
        ] {
            assert!(!should_check(&settings, now, activity, CheckTrigger::Manual));
            assert!(!should_check(&settings, now, activity, CheckTrigger::Automatic));
        }
        assert!(should_check(&settings, now, Activity::default(), CheckTrigger::Automatic));
    }

    #[test]
    fn an_empty_feed_never_checks_and_disabled_only_stops_automatic_checks() {
        let now = 1_800_000_000;
        let disabled = UpdaterSettings { enabled: false, ..settings() };
        assert!(!should_check(&disabled, now, Activity::default(), CheckTrigger::Automatic));
        assert!(should_check(&disabled, now, Activity::default(), CheckTrigger::Manual));

        let empty = UpdaterSettings { feed_url: "  ".into(), ..settings() };
        assert!(!should_check(&empty, now, Activity::default(), CheckTrigger::Manual));
        assert!(!should_check(&empty, now, Activity::default(), CheckTrigger::Automatic));
    }

    #[test]
    fn manifest_parsing_accepts_required_and_optional_fields() {
        let parsed = parse_manifest(
            r#"{
                "version": "1.2.3",
                "url": "https://example.com/laqtah-1.2.3.tar.gz",
                "notes": "Fixed capture",
                "published_at": "2026-12-10T00:00:00Z",
                "sha256": "abc123"
            }"#,
        )
        .unwrap();
        assert_eq!(parsed.version, "1.2.3");
        assert_eq!(parsed.notes, "Fixed capture");
        assert_eq!(parsed.sha256.as_deref(), Some("abc123"));

        let minimal = parse_manifest(
            r#"{"version":"2.0.0","url":"https://example.com/laqtah-2.0.0.tar.gz"}"#,
        )
        .unwrap();
        assert!(minimal.notes.is_empty());
        assert_eq!(minimal.published_at, None);
        assert_eq!(minimal.sha256, None);
    }

    #[test]
    fn manifest_parsing_rejects_missing_or_malformed_identity() {
        assert!(parse_manifest(r#"{"url":"https://example.com"}"#).is_err());
        assert!(parse_manifest(r#"{"version":"1.0.0"}"#).is_err());
        assert!(
            parse_manifest(r#"{"version":"not a version","url":"https://example.com"}"#).is_err()
        );
    }

    #[test]
    fn an_http_release_page_is_rejected() {
        let update = evaluate_manifest(
            Manifest { url: "http://example.com/laqtah".into(), ..manifest("0.2.0") },
            &settings(),
            "0.1.0",
        );
        assert!(update.is_err());
    }

    #[test]
    fn a_release_for_another_channel_is_not_an_update() {
        let stable = evaluate_manifest(
            Manifest { channel: UpdateChannel::Dev, ..manifest("0.2.0") },
            &settings(),
            "0.1.0",
        )
        .unwrap();
        assert!(stable.is_none());

        let mut dev = settings();
        dev.channel = UpdateChannel::Dev;
        let update = evaluate_manifest(
            Manifest { channel: UpdateChannel::Dev, ..manifest("0.2.0") },
            &dev,
            "0.1.0",
        )
        .unwrap();
        assert_eq!(update.map(|update| update.version), Some("0.2.0".into()));
    }

    #[test]
    fn a_feed_with_one_release_per_channel_picks_only_the_configured_channel() {
        let document = parse_manifest_document(
            r#"{
                "releases": {
                    "stable": {
                        "version": "1.0.0",
                        "url": "https://example.com/stable",
                        "notes": "Stable notes"
                    },
                    "dev": {
                        "version": "1.1.0-dev.2",
                        "url": "https://example.com/dev",
                        "notes": "Dev notes"
                    }
                }
            }"#,
        )
        .unwrap();
        let stable = evaluate_document(document.clone(), &settings(), "0.9.0").unwrap();
        assert_eq!(stable.map(|update| update.version), Some("1.0.0".into()));

        let mut dev = settings();
        dev.channel = UpdateChannel::Dev;
        let update = evaluate_document(document, &dev, "0.9.0").unwrap();
        assert_eq!(update.map(|update| update.version), Some("1.1.0-dev.2".into()));

        let mut missing = settings();
        missing.channel = UpdateChannel::Dev;
        let only_stable = parse_manifest_document(
            r#"{"releases":{"stable":{"version":"1.0.0","url":"https://example.com/stable"}}}"#,
        )
        .unwrap();
        assert!(evaluate_document(only_stable, &missing, "0.9.0").unwrap().is_none());
    }

    #[test]
    fn the_channel_notes_url_is_readable_without_an_update() {
        let root = std::env::temp_dir().join(laqtah_storage::storage::new_clip_id());
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("release.json");
        std::fs::write(
            &path,
            r#"{"releases":{"dev":{"version":"0.0.0-dev-2","url":"https://example.com/dev","notes_url":"https://example.com/dev-notes.json"}}}"#,
        )
        .unwrap();
        let mut settings = settings();
        settings.feed_url = path.to_string_lossy().into_owned();
        settings.channel = UpdateChannel::Dev;
        assert_eq!(channel_notes_url(&settings).unwrap(), "https://example.com/dev-notes.json");
        settings.channel = UpdateChannel::Stable;
        assert!(channel_notes_url(&settings).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_local_manifest_file_is_read_without_a_network() {
        let root = std::env::temp_dir().join(laqtah_storage::storage::new_clip_id());
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("release.json");
        std::fs::write(
            &path,
            r#"{"version":"9.9.9","url":"https://example.com/laqtah","notes":"fixture"}"#,
        )
        .unwrap();
        let ManifestDocument::Single(parsed) = load_manifest(&path.to_string_lossy()).unwrap()
        else {
            panic!("a single release parses as one manifest");
        };
        assert_eq!(parsed.version, "9.9.9");
        let ManifestDocument::Single(parsed) =
            load_manifest(&format!("file://{}", path.display())).unwrap()
        else {
            panic!("a single release parses as one manifest");
        };
        assert_eq!(parsed.notes, "fixture");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn browser_style_file_urls_become_local_paths() {
        #[cfg(unix)]
        {
            assert_eq!(
                local_path("file:///tmp/release.json"),
                std::path::Path::new("/tmp/release.json")
            );
            assert_eq!(local_path("/tmp/release.json"), std::path::Path::new("/tmp/release.json"));
        }
        #[cfg(windows)]
        {
            assert_eq!(
                local_path("file:///C:/feed/release.json"),
                std::path::Path::new("C:/feed/release.json")
            );
            assert_eq!(
                local_path(r"C:\feed\release.json"),
                std::path::Path::new(r"C:\feed\release.json")
            );
        }
    }

    #[test]
    fn only_https_feed_urls_are_accepted_for_production() {
        assert!(validate_feed_url("https://example.com/laqtah.json").is_ok());
        assert!(validate_feed_url("").is_ok());
        assert!(validate_feed_url("http://example.com/laqtah.json").is_err());
        assert!(validate_feed_url("/tmp/release.json").is_err());
    }
}
