use super::observer::Observer;
use crate::{config::env_float, daemon::config};
use anyhow::{Context, Result};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub(in crate::daemon) fn health_file(home: &Path, repo: &Path) -> PathBuf {
    let hash = hex::encode(Sha256::digest(repo.to_string_lossy().as_bytes()));
    home.join("watch-health")
        .join(format!("{}.json", &hash[..16]))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub(super) struct Health {
    interval: f64,
    last_write: Option<(Instant, bool)>,
    path: Option<PathBuf>,
    started: f64,
    events_seen: usize,
    last_event: Option<f64>,
}

impl Health {
    pub(super) fn new(repo: &Path) -> Self {
        Self {
            path: config::home().ok().map(|home| health_file(&home, repo)),
            interval: env_float("CRG_WATCH_HEALTH_INTERVAL", 10.0),
            last_write: None,
            started: now(),
            events_seen: 0,
            last_event: None,
        }
    }
    pub(super) fn report(&mut self, repo: &Path, observer: &Observer, phase: &str, force: bool) {
        if !force
            && self.last_write.is_some_and(|(at, degraded)| {
                degraded == observer.degraded && at.elapsed().as_secs_f64() < self.interval
            })
        {
            return;
        }
        let _ = (|| -> Result<()> {
            let path = self.path.as_ref().context("no health location")?;
            let parent = path.parent().context("missing health directory")?;
            fs::create_dir_all(parent)?;
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer(
                &mut file,
                &json!({
                    "repo":repo,"pid":std::process::id(),"started_at":self.started,"updated_at":now(),
                    "observer_alive":true,"last_event_at":self.last_event,"events_seen":self.events_seen,
                    "watched_paths":observer.watched(),"dead_threads":[],"degraded":observer.degraded,"failed_paths":observer.failed,"phase":phase
                }),
            )?;
            file.flush()?;
            file.persist(path)?;
            self.last_write = Some((Instant::now(), observer.degraded));
            Ok(())
        })();
    }
    pub(super) fn record_event(&mut self) {
        self.events_seen += 1;
        self.last_event = Some(now());
    }
    pub(super) fn clear(&self) {
        if let Some(path) = &self.path
            && fs::read(path)
                .ok()
                .and_then(|s| serde_json::from_slice::<serde_json::Value>(&s).ok())
                .is_some_and(|v| v["pid"].as_u64() == Some(std::process::id().into()))
        {
            let _ = fs::remove_file(path);
        }
    }
}
