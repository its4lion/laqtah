//! Notify-only update checks owned by the background controller.
//!
//! Nothing here downloads, installs or restarts the application. A periodic worker waits until
//! the recorder is idle, reads the configured manifest at most once a day, and sends the normal
//! desktop notice when a newer release exists. Manual checks use the same path.

use super::Controller;
use anyhow::{Context, Result, bail};
use laqtah_contract::{CaptureStatus, Reply, UpdateChannel, UpdateInfo, UpdateStatus};
use laqtah_storage::settings::{StoredSettings, UpdaterSettings};
use laqtah_storage::storage;
use laqtah_update::{Activity, CheckTrigger};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

/// Let startup, shortcut restoration and an automatic recording settle before the first check.
const STARTUP_DELAY: Duration = Duration::from_secs(60);
/// Re-check the gating conditions without contacting the feed more than the updater allows.
const POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(crate) struct Cache {
    available: Option<UpdateInfo>,
    error: Option<String>,
}

impl Controller {
    /// Starts the background update worker. It never blocks startup or the recorder.
    pub(crate) fn start_update_worker(self: &Arc<Self>) -> Result<()> {
        let this = Arc::clone(self);
        let stop = self.background_stop.clone();
        let worker = std::thread::Builder::new().name("update-check".into()).spawn(move || {
            if !wait_until(&stop, STARTUP_DELAY) {
                return;
            }
            loop {
                if stop.load(Ordering::SeqCst) || this.is_quitting() {
                    break;
                }
                if this.automatic_update_due() {
                    match this.check_for_updates(CheckTrigger::Automatic) {
                        Ok(_) => {}
                        // An automatic failure stays in the status row; it must not
                        // interrupt recording or turn into a desktop error notice.
                        Err(error) => eprintln!("The update check failed: {error:#}"),
                    }
                }
                if !wait_until(&stop, POLL_INTERVAL) {
                    break;
                }
            }
        })?;
        self.background_workers
            .lock()
            .map_err(|_| anyhow::anyhow!("Update worker unavailable"))?
            .push(worker);
        Ok(())
    }

    /// The persisted updater block and the last in-memory result.
    pub(crate) fn update_status(&self) -> Result<UpdateStatus> {
        let settings = stored_updater_settings()?;
        let cache = self.update.lock().map_err(|_| anyhow::anyhow!("Update status unavailable"))?;
        Ok(UpdateStatus {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            release_notes: laqtah_update::bundled_notes(
                env!("CARGO_PKG_VERSION"),
                settings.channel,
            ),
            channel: settings.channel,
            enabled: settings.enabled,
            feed_url: settings.feed_url,
            last_check_unix: settings.last_check_unix,
            skipped_version: settings.skipped_version,
            available: cache.available.clone(),
            error: cache.error.clone(),
        })
    }

    /// Checks the feed now when the recorder is idle. Manual checks bypass the daily interval.
    pub(crate) fn check_for_updates(&self, trigger: CheckTrigger) -> Result<UpdateStatus> {
        let _serialized =
            self.update_check.lock().map_err(|_| anyhow::anyhow!("Update check unavailable"))?;
        let settings = stored_updater_settings()?;
        let now = storage::unix_seconds();
        let activity = self.update_activity();
        if !laqtah_update::should_check(&settings, now, activity, trigger) {
            if settings.feed_url.trim().is_empty() {
                bail!("No update feed is configured");
            }
            if !activity.is_idle() {
                bail!(
                    "Stop recording and wait for saves or exports to finish before checking for updates"
                );
            }
            // An automatic poll that is not due yet (or disabled) is a quiet no-op.
            return self.update_status();
        }

        // Count the attempt before the network call so a failed or slow feed cannot make the
        // worker retry every poll.
        StoredSettings::update(|stored| stored.updater.last_check_unix = Some(now))
            .context("Could not record the update check time")?;
        let result = laqtah_update::check(&settings, env!("CARGO_PKG_VERSION"));
        let mut cache =
            self.update.lock().map_err(|_| anyhow::anyhow!("Update status unavailable"))?;
        match result {
            Ok(Some(update)) => {
                let changes = if settings.channel == UpdateChannel::Dev
                    && !update.notes_url.trim().is_empty()
                {
                    laqtah_update::load_dev_notes(&update.notes_url)
                        .map(|notes| {
                            laqtah_update::changes_since(
                                &notes,
                                env!("CARGO_PKG_VERSION"),
                                &update.version,
                            )
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let notice = crate::desktop::Notice::UpdateAvailable {
                    version: update.version.clone(),
                    url: update.url.clone(),
                    notes: update.notes.clone(),
                };
                cache.available = Some(UpdateInfo {
                    version: update.version,
                    url: update.url,
                    notes: update.notes,
                    notes_url: update.notes_url,
                    changes,
                });
                cache.error = None;
                drop(cache);
                self.feedback.push(notice);
            }
            Ok(None) => {
                cache.available = None;
                cache.error = None;
            }
            Err(error) => {
                cache.error = Some(format!("{error:#}"));
                drop(cache);
                if trigger == CheckTrigger::Manual {
                    return Err(error);
                }
            }
        }
        self.update_status()
    }

    /// Persists a feed and channel even while recording; changing either resets the daily timer
    /// and the skipped version.
    pub(crate) fn set_update_settings(
        &self,
        feed_url: &str,
        enabled: bool,
        channel: UpdateChannel,
    ) -> Result<Reply> {
        let feed = feed_url.trim().to_owned();
        laqtah_update::validate_feed_url(&feed)?;
        let previous = stored_updater_settings()?;
        let saved = self.change_defaults(|stored| {
            if stored.updater.feed_url != feed || stored.updater.channel != channel {
                stored.updater.last_check_unix = None;
                stored.updater.skipped_version = None;
            }
            stored.updater.feed_url = feed.clone();
            stored.updater.enabled = enabled;
            stored.updater.channel = channel;
        })?;
        if previous.feed_url != saved.updater.feed_url || previous.channel != saved.updater.channel
        {
            self.clear_update_cache();
        }
        Ok(Reply::UpdateStatus { status: self.update_status()? })
    }

    /// Remembers a version so neither an automatic nor a manual check reports it again.
    pub(crate) fn skip_update(&self, version: &str) -> Result<Reply> {
        let normalized = laqtah_update::normalize_version(version)?.to_string();
        self.change_defaults(|stored| {
            stored.updater.skipped_version = Some(normalized.clone());
        })?;
        if let Ok(mut cache) = self.update.lock()
            && cache.available.as_ref().is_some_and(|update| update.version == normalized)
        {
            cache.available = None;
        }
        Ok(Reply::UpdateStatus { status: self.update_status()? })
    }

    fn automatic_update_due(&self) -> bool {
        let Ok(settings) = stored_updater_settings() else {
            return false;
        };
        laqtah_update::should_check(
            &settings,
            storage::unix_seconds(),
            self.update_activity(),
            CheckTrigger::Automatic,
        )
    }

    /// Maps the recorder and media state onto the updater's explicit idle rules.
    ///
    /// A poisoned lock reports busy: an update check is never more important than an unknown
    /// capture state.
    fn update_activity(&self) -> Activity {
        let status = self.state.lock().map(|state| state.status).unwrap_or(CaptureStatus::Saving);
        let exporting = self.job.lock().map(|job| job.running).unwrap_or(true);
        Activity {
            recording: matches!(
                status,
                CaptureStatus::Filling | CaptureStatus::Ready | CaptureStatus::Recording
            ),
            saving: matches!(status, CaptureStatus::Saving) || self.recorder_saving(),
            exporting,
            starting: matches!(status, CaptureStatus::Starting) || self.recorder_busy(),
        }
    }

    fn clear_update_cache(&self) {
        if let Ok(mut cache) = self.update.lock() {
            *cache = Cache::default();
        }
    }
}

/// Reads the updater block from the same settings file the window edits. A missing file keeps
/// the private-build default: disabled with no feed.
fn stored_updater_settings() -> Result<UpdaterSettings> {
    Ok(StoredSettings::load().map(|settings| settings.updater).unwrap_or_default())
}

/// Sleeps in short steps so quit joins the worker promptly.
fn wait_until(stop: &AtomicBool, duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(Duration::from_secs(1)));
    }
    !stop.load(Ordering::SeqCst)
}
