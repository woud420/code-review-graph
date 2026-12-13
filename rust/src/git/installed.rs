use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

pub(super) fn paths(root: &Path) -> HashSet<PathBuf> {
    let manifest = root.join(".code-review-graph/install-manifest.json");
    let bytes = match fs::read(&manifest) {
        Ok(bytes) => bytes,
        Err(err) => {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("WARNING: Could not read {}: {err}", manifest.display());
            }
            return HashSet::new();
        }
    };
    let data: Value = match serde_json::from_slice(&bytes) {
        Ok(data) => data,
        Err(err) => {
            eprintln!(
                "WARNING: Ignoring {}: not valid JSON ({err})",
                manifest.display()
            );
            return HashSet::new();
        }
    };
    let Some(files) = data["files"].as_array().filter(|_| data["version"] == 1) else {
        eprintln!(
            "WARNING: Ignoring {}: not a version 1 install manifest",
            manifest.display()
        );
        return HashSet::new();
    };
    // Discovery accepts valid entries in a mixed list. It never uses them to write files.
    files
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|entry| {
            let path = Path::new(entry)
                .strip_prefix(".")
                .unwrap_or(Path::new(entry));
            (!path.as_os_str().is_empty()
                && path.components().all(|c| matches!(c, Component::Normal(_))))
            .then(|| path.components().collect())
        })
        .collect()
}

pub(crate) fn untracked(root: &Path) -> HashSet<PathBuf> {
    let mut installed = paths(root);
    if installed.is_empty() {
        return installed;
    }
    if super::svn::working_copy(root) {
        return HashSet::new();
    }
    if !root.ancestors().any(|p| p.join(".git").exists()) {
        return installed;
    }
    // Use the index, not HEAD. Staging a generated file immediately opts it in.
    let mut args = vec!["--literal-pathspecs", "ls-files", "-z", "--"];
    args.extend(installed.iter().filter_map(|p| p.to_str()));
    let Ok((true, bytes)) = super::timed(root, &args, "CRG_GIT_TIMEOUT", 30.) else {
        return HashSet::new();
    };
    for path in bytes
        .split(|&b| b == 0)
        .filter_map(|s| std::str::from_utf8(s).ok())
    {
        installed.remove(Path::new(path));
    }
    installed
}
