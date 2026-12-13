use crate::{config::env_int, graph::discovery::Inventory};
use notify::RecursiveMode::{self, NonRecursive, Recursive};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub(super) type Paths = BTreeMap<PathBuf, RecursiveMode>;

pub(super) struct Limits {
    depth: usize,
    threshold: usize,
    budget: usize,
}

impl Limits {
    pub(super) fn load() -> Self {
        Self {
            depth: env_int("CRG_WATCH_PLAN_DEPTH", 3).max(1) as usize,
            threshold: env_int("CRG_WATCH_SPLIT_MIN_DIRS", 4).max(0) as usize,
            budget: env_int("CRG_MAX_WATCH_SCHEDULES", 24).max(1) as usize,
        }
    }

    pub(super) fn plan(&self, root: &Path, inventory: &Inventory) -> (Paths, bool) {
        let (mut paths, fallback) = self.subtree(root, inventory);
        for outside in inventory.external_folders.keys() {
            paths.insert(outside.clone(), Recursive);
        }
        (paths, fallback)
    }

    fn subtree(&self, root: &Path, inventory: &Inventory) -> (Paths, bool) {
        // Splitting never reduces the number of watches. Work breadth-first,
        // retaining the deepest affordable level instead of rescanning the tree.
        let mut accepted = Paths::from([(root.to_owned(), Recursive)]);
        let mut frontier = vec![root.to_owned()];
        let mut children = BTreeMap::new();
        for depth in 0..=self.depth {
            let mut candidate = accepted.clone();
            let mut next = Vec::new();
            for dir in frontier {
                let mut remaining = self.threshold;
                let mut kept = vec![];
                for child in directories(&dir) {
                    if inventory.directories.contains(&child) {
                        kept.push(child);
                    } else if remaining > 0 {
                        remaining -= weight(child, remaining);
                    }
                }
                next.extend(kept.iter().cloned());
                children.insert(dir.clone(), kept);
                if remaining != 0 {
                    continue;
                }
                for ancestor in dir.ancestors().take_while(|p| p.starts_with(root)) {
                    if candidate.insert(ancestor.to_owned(), NonRecursive) == Some(NonRecursive) {
                        break;
                    }
                    for child in &children[ancestor] {
                        candidate.entry(child.clone()).or_insert(Recursive);
                    }
                    if candidate.len() > self.budget {
                        return if depth <= 1 {
                            (Paths::from([(root.to_owned(), Recursive)]), true)
                        } else {
                            (accepted, false)
                        };
                    }
                }
            }
            accepted = candidate;
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        (accepted, false)
    }
}

fn directories(path: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
}

fn weight(directory: PathBuf, cap: usize) -> usize {
    let mut total = 1;
    let mut stack = vec![directory];
    while total < cap
        && let Some(dir) = stack.pop()
    {
        for child in directories(&dir) {
            total += 1;
            if total == cap {
                break;
            }
            stack.push(child);
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_budget_prefers_shallower_splits_to_recursive_fallback() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        for path in [
            "target/a/b/c",
            "a/b/node_modules/d/e/f",
            "a/b/src",
            "sibling",
        ] {
            fs::create_dir_all(root.join(path))?;
        }
        let inventory = Inventory::discover(root, false)?;
        let mut limits = Limits {
            depth: 2,
            threshold: 4,
            budget: 5,
        };
        let (paths, fallback) = limits.plan(root, &inventory);
        assert!(!fallback);
        assert_eq!(paths.len(), 5);
        assert_eq!(paths[&root.join("a/b")], NonRecursive);
        assert_eq!(paths[&root.join("a/b/src")], Recursive);
        assert_eq!(paths[&root.join("sibling")], Recursive);
        limits.budget = 3;
        let (paths, fallback) = limits.plan(root, &inventory);
        assert!(!fallback);
        assert_eq!(paths.len(), 3);
        assert_eq!(paths[&root.join("a")], Recursive);
        limits.budget = 1;
        let single = Paths::from([(root.to_owned(), Recursive)]);
        assert_eq!(limits.plan(root, &inventory), (single.clone(), true));
        limits.threshold = 5;
        assert_eq!(limits.plan(root, &inventory), (single, false));
        Ok(())
    }
}
