mod health;
mod observer;
mod plan;

use crate::{
    canonical::{self, embeddings::Refresh, postprocess::Level},
    graph::discovery::Inventory,
};
use anyhow::{Result, bail, ensure};
use health::Health;
pub(super) use health::health_file;
use observer::Observer;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub struct Session {
    pub root: PathBuf,
    pub database: PathBuf,
    pub follow: bool,
    pub embedding: Option<(String, String)>,
}

impl Session {
    fn reconcile(
        &self,
        inventory: &Inventory,
        deferred: &BTreeSet<String>,
        stop: &AtomicBool,
    ) -> Result<()> {
        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let request = self
                .embedding
                .as_ref()
                .map(|(p, m)| (p.as_str(), m.as_str()));
            match canonical::index_sources(
                &self.root,
                &self.database,
                false,
                Level::Full,
                false,
                request,
                canonical::Sources::Watching(inventory, deferred),
            ) {
                Ok(report) => {
                    if let Refresh::Failed { class, reason } = report.embeddings {
                        bail!(
                            "watch post-processing reported warnings: Embedding refresh failed: {class}: {reason}"
                        );
                    }
                    return Ok(());
                }
                Err(e) if e.to_string() == "another writer is using this graph" => {
                    thread::sleep(Duration::from_millis(100))
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub fn run(&self, stop: &AtomicBool, indexed: Option<BTreeSet<String>>) -> Result<()> {
        let mut health = Health::new(&self.root);
        let mut observer = Observer::start()?;
        health.report(&self.root, &observer, "initial-build", true);
        let run = (|| -> Result<()> {
            let first = Inventory::discover(&self.root, self.follow)?;
            observer.sync(&self.root, &first)?;
            // Install the watches before choosing the snapshot that enters the database.
            let mut inventory = Inventory::discover(&self.root, self.follow)?;
            // The daemon owns its initial build. Foreground and MCP sessions
            // defer pre-existing, unindexed files until the first edit.
            let mut deferred: BTreeSet<_> = first
                .files
                .iter()
                .filter(|p| {
                    indexed
                        .as_ref()
                        .is_some_and(|existing| !existing.contains(*p))
                        && !first.followed_files.contains(*p)
                })
                .cloned()
                .collect();
            deferred
                .retain(|p| inventory.stamps.get(Path::new(p)) == first.stamps.get(Path::new(p)));
            self.reconcile(&inventory, &deferred, stop)?;
            observer.sync(&self.root, &inventory)?;
            ensure!(
                observer.watched() > 0,
                "watch observer has no watches on {}",
                self.root.display()
            );
            health.report(&self.root, &observer, "watching", true);
            eprintln!(
                "INFO: Watching {} for changes... (Ctrl+C to stop)",
                self.root.display()
            );
            let mut heartbeat = Instant::now();
            let mut last_scan = Instant::now();
            let mut first_event = None;
            while !stop.load(Ordering::Relaxed) {
                if observer.changed()? && first_event.is_none() {
                    first_event = Some(Instant::now());
                }
                if first_event.is_some_and(|t| t.elapsed() >= Duration::from_secs(1))
                    || last_scan.elapsed() >= Duration::from_secs(5)
                {
                    ensure!(
                        self.root.is_dir(),
                        "watch root disappeared: {}",
                        self.root.display()
                    );
                    let next = Inventory::discover(&self.root, self.follow)?;
                    observer.sync(&self.root, &next)?;
                    ensure!(
                        observer.watched() > 0,
                        "watch observer has no watches on {}",
                        self.root.display()
                    );
                    if next.stamps != inventory.stamps {
                        deferred.retain(|p| {
                            next.stamps.get(Path::new(p)).is_some_and(|stamp| {
                                inventory.stamps.get(Path::new(p)) == Some(stamp)
                            })
                        });
                        self.reconcile(&next, &deferred, stop)?;
                        health.record_event();
                    }
                    inventory = next;
                    last_scan = Instant::now();
                    first_event = None;
                }
                if heartbeat.elapsed() >= Duration::from_secs(1) {
                    health.report(&self.root, &observer, "watching", false);
                    heartbeat = Instant::now();
                }
            }
            Ok(())
        })();
        health.clear();
        if run.is_ok() {
            eprintln!("INFO: Watch stopped.");
        }
        run
    }
}
