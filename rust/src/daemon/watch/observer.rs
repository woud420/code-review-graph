use super::plan::{Limits, Paths};
use crate::{config::env_int, graph::discovery::Inventory};
use anyhow::{Result, bail};
use notify::{EventKind, Watcher};
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};

pub(super) struct Observer {
    native: notify::RecommendedWatcher,
    messages: mpsc::Receiver<notify::Result<notify::Event>>,
    limits: Limits,
    cap: usize,
    scheduled: Paths,
    pub(super) failed: Vec<PathBuf>,
    pub(super) degraded: bool,
}

impl Observer {
    pub(super) fn start() -> Result<Self> {
        let (send, messages) = mpsc::channel();
        // Followed external roots have their own explicit schedules.
        let config = notify::Config::default().with_follow_symlinks(false);
        let native = notify::RecommendedWatcher::new(
            move |event| {
                let _ = send.send(event);
            },
            config,
        )?;
        Ok(Self {
            native,
            messages,
            limits: Limits::load(),
            cap: env_int("CRG_MAX_UNWATCHED_TRACKED", 256).max(0) as usize,
            scheduled: Paths::new(),
            failed: vec![],
            degraded: false,
        })
    }

    pub(super) fn sync(&mut self, root: &Path, inventory: &Inventory) -> Result<()> {
        let (desired, fallback) = self.limits.plan(root, inventory);
        if fallback && !self.degraded {
            eprintln!(
                "WARNING: {} needs more watches to skip its ignored trees; falling back to one recursive watch (raise CRG_MAX_WATCH_SCHEDULES to split it)",
                root.display()
            );
        }
        if self
            .scheduled
            .iter()
            .any(|(dir, mode)| desired.get(dir).is_some_and(|new| new != mode))
        {
            // notify keys watches by path. Stage recursive mode changes on a
            // separate backend so a refused child cannot break live coverage.
            let count = desired.len();
            let replacement = Self::start().and_then(|mut next| {
                next.install(desired)?;
                anyhow::ensure!(next.watched() == count, "incomplete replacement watch plan");
                Ok(next)
            });
            match replacement {
                Ok(next) => *self = next,
                Err(error) => {
                    self.degraded = true;
                    eprintln!(
                        "WARNING: Could not apply watch replan; keeping existing watches: {error}"
                    );
                    return Ok(());
                }
            }
        } else {
            self.install(desired)?;
        }
        self.degraded = fallback || !self.failed.is_empty();
        Ok(())
    }

    fn install(&mut self, mut desired: Paths) -> Result<()> {
        self.failed.clear();
        if self.scheduled != desired {
            let mut paths = self.native.paths_mut();
            for dir in self.scheduled.keys() {
                if !desired.contains_key(dir) {
                    let _ = paths.remove(dir);
                }
            }
            self.failed = register(&mut desired, &self.scheduled, self.cap, |dir, mode| {
                paths.add(dir, mode)
            });
            paths.commit()?;
            self.scheduled = desired;
        }
        Ok(())
    }

    pub(super) fn watched(&self) -> usize {
        self.scheduled.len()
    }

    pub(super) fn changed(&self) -> Result<bool> {
        match self.messages.recv_timeout(Duration::from_millis(100)) {
            Ok(Ok(event)) => Ok(!matches!(event.kind, EventKind::Access(_))),
            Ok(Err(error)) => Err(error.into()),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(false),
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("filesystem observer stopped"),
        }
    }
}

fn register(
    desired: &mut Paths,
    previous: &Paths,
    cap: usize,
    mut add: impl FnMut(&Path, notify::RecursiveMode) -> notify::Result<()>,
) -> Vec<PathBuf> {
    let mut failures = std::collections::VecDeque::new();
    desired.retain(|dir, mode| {
        if previous.get(dir) == Some(mode) {
            return true;
        }
        if let Err(error) = add(dir, *mode) {
            eprintln!("WARNING: Could not watch {}: {error}", dir.display());
            failures.push_back(dir.clone());
            if failures.len() > cap {
                failures.pop_front();
            }
            return false;
        }
        true
    });
    failures.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_watches_are_bounded_and_retried_without_rescheduling_healthy_paths() {
        let plan: Paths = ["a", "b", "c", "d"]
            .into_iter()
            .map(|s| (PathBuf::from(s), notify::RecursiveMode::Recursive))
            .collect();
        let mut live = plan.clone();
        let failed = register(&mut live, &Paths::new(), 2, |path, _| {
            if path == Path::new("b") {
                Ok(())
            } else {
                Err(notify::Error::path_not_found())
            }
        });
        assert_eq!(failed, [PathBuf::from("c"), PathBuf::from("d")]);
        assert_eq!(live.len(), 1);
        let mut retry = plan.clone();
        let failed = register(&mut retry, &live, 2, |path, _| {
            assert_ne!(path, Path::new("b"));
            Ok(())
        });
        assert!(failed.is_empty());
        assert_eq!(retry, plan);
    }
}
