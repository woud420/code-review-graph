use super::command;
use anyhow::Result;
use regex::Regex;
use std::{collections::HashSet, path::Path, sync::LazyLock};

pub fn working_copy(root: &Path) -> bool {
    root.ancestors()
        .find_map(|p| {
            if p.join(".git").exists() {
                Some(false)
            } else if p.join(".svn").exists() {
                Some(true)
            } else {
                None
            }
        })
        .unwrap_or(false)
}

pub(super) fn revision(base: &str) -> Option<&str> {
    static VALID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^r?[0-9]+(:r?[0-9]+|:HEAD|:BASE|:COMMITTED)?$").unwrap());
    VALID.is_match(base).then_some(base)
}

pub(crate) fn info(root: &Path) -> Option<(String, String)> {
    let (code, bytes) = command(
        "svn",
        root,
        &["info", "--non-interactive"],
        "CRG_GIT_TIMEOUT",
        30.,
    )
    .ok()?;
    if code != 0 {
        return None;
    }
    let info = String::from_utf8_lossy(&bytes);
    let field = |key| {
        info.lines()
            .find_map(|s| s.strip_prefix(key))
            .map(str::trim)
            .unwrap_or("")
    };
    let url = field("URL: ");
    let branch = ["/branches/", "/tags/", "/trunk"]
        .iter()
        .find_map(|key| url.find(key).map(|pos| &url[pos + 1..]))
        .unwrap_or_else(|| url.trim_end_matches('/').rsplit('/').next().unwrap_or(""));
    Some((branch.to_owned(), field("Revision: ").to_owned()))
}

pub(crate) fn tracked(root: &Path) -> Option<HashSet<String>> {
    let (code, bytes) = command(
        "svn",
        root,
        &["list", "--recursive", "--non-interactive"],
        "CRG_GIT_TIMEOUT",
        60.,
    )
    .ok()?;
    if code != 0 {
        return None;
    }
    let files: HashSet<_> = String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.ends_with('/'))
        .map(str::to_owned)
        .collect();
    (!files.is_empty()).then_some(files)
}

pub(super) fn changes(root: &Path, base: &str, setting: &str, seconds: f64) -> Result<Vec<String>> {
    let revision = revision(base);
    let args = match revision {
        Some(r) => vec!["diff", "--summarize", "--non-interactive", "-r", r],
        None => vec!["status", "--non-interactive"],
    };
    let (code, bytes) = command("svn", root, &args, setting, seconds)?;
    if code != 0 {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for row in String::from_utf8_lossy(&bytes).lines() {
        let Some(&status) = row.as_bytes().first() else {
            continue;
        };
        let path = if revision.is_some() {
            if !b"MAD".contains(&status) {
                continue;
            }
            row.get(1..)
        } else {
            if !b"MADRC".contains(&status) {
                continue;
            }
            row.get(8..).or_else(|| row.get(1..))
        };
        if let Some(p) = path.map(str::trim).filter(|p| !p.is_empty()) {
            files.push(p.to_string());
        }
    }
    Ok(files)
}

pub fn diff(root: &Path, base: &str) -> Result<(bool, Vec<u8>)> {
    let mut args = vec!["diff", "--non-interactive"];
    if let Some(rev) = revision(base) {
        args.extend(["-r", rev]);
    }
    let (code, bytes) = command("svn", root, &args, "CRG_GIT_TIMEOUT", 30.)?;
    Ok((code == 0, bytes))
}
