mod discovery;
pub use discovery::{Vcs, enclosing_home, project_root};
pub(crate) mod installed;
pub(crate) mod revision;
pub mod svn;
use anyhow::{Context, Result, bail};
use std::{
    collections::HashSet,
    io::Read,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub fn timed(root: &Path, args: &[&str], setting: &str, default: f64) -> Result<(bool, Vec<u8>)> {
    let (code, bytes) = output(root, args, setting, default)?;
    Ok((code == 0, bytes))
}

fn output(root: &Path, args: &[&str], setting: &str, default: f64) -> Result<(i32, Vec<u8>)> {
    command("git", root, args, setting, default)
}

fn configured_timeout(key: &str) -> Option<f64> {
    std::env::var(key)
        .ok()?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|s| s.is_finite() && *s >= 0.)
}

fn time_limit(setting: &str, default: f64) -> (f64, &str) {
    if let Some(seconds) = configured_timeout(setting) {
        return (seconds, setting);
    }
    if setting == "CRG_DISCOVERY_TIMEOUT"
        && let Some(seconds) = configured_timeout("CRG_GIT_TIMEOUT")
    {
        return (seconds, "CRG_GIT_TIMEOUT");
    }
    (default, setting)
}

fn command(
    program: &str,
    root: &Path,
    args: &[&str],
    setting: &str,
    default: f64,
) -> Result<(i32, Vec<u8>)> {
    let (seconds, knob) = time_limit(setting, default);
    run_command(program, root, args, seconds, knob)
}

pub fn live_head(root: &Path) -> Option<String> {
    if !root.join(".git").exists() {
        return None;
    }
    let (status, bytes) = run_command(
        "git",
        root,
        &["rev-parse", "--verify", "HEAD"],
        1.,
        "provenance",
    )
    .ok()?;
    let sha = String::from_utf8_lossy(&bytes).trim().to_owned();
    (status == 0 && !sha.is_empty()).then_some(sha)
}

fn timeout_error(program: &str, seconds: f64, knob: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "could not determine the changes: {program} timed out after {seconds}s. Raise {knob}, or re-run when the repository is not busy."
    )
}

fn run_command(
    program: &str,
    root: &Path,
    args: &[&str],
    seconds: f64,
    knob: &str,
) -> Result<(i32, Vec<u8>)> {
    if seconds == 0. {
        return Err(timeout_error(program, seconds, knob));
    }
    let mut command = Command::new(program);
    if program == "git" {
        discovery::bound_search(&mut command, root);
    }
    let mut child = command
        .current_dir(root)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not determine the changes: {program} could not be run. Install {program} and make sure it is on PATH."))?;
    let mut stdout = child
        .stdout
        .take()
        .with_context(|| format!("{program} output unavailable"))?;
    let read = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).map(|_| bytes)
    });
    let start = Instant::now();
    // Most revision probes finish in a few milliseconds. Back off for longer diffs.
    let mut poll_ms = 1;
    loop {
        if let Some(exit) = child.try_wait()? {
            let bytes = read
                .join()
                .map_err(|_| anyhow::anyhow!("{program} output unavailable"))??;
            return Ok((exit.code().unwrap_or(-1), bytes));
        }
        if start.elapsed().as_secs_f64() >= seconds {
            let _ = child.kill();
            let _ = child.wait();
            return Err(timeout_error(program, seconds, knob));
        }
        std::thread::sleep(Duration::from_millis(poll_ms));
        poll_ms = (poll_ms + 1).min(5);
    }
}
pub enum Scope {
    Review,
    Update { authoritative: bool },
}

pub fn changed_paths(root: &Path, base: &str, scope: Scope) -> Result<Vec<String>> {
    let (setting, seconds) = match scope {
        Scope::Review => ("CRG_DISCOVERY_TIMEOUT", 3.),
        Scope::Update { .. } => ("CRG_GIT_TIMEOUT", 30.),
    };
    if svn::working_copy(root) {
        let paths = svn::changes(root, base, setting, seconds)?;
        if paths.is_empty() && matches!(scope, Scope::Review) && svn::revision(base).is_some() {
            return svn::changes(root, "", setting, seconds);
        }
        return Ok(paths);
    }
    let authoritative = matches!(
        scope,
        Scope::Update {
            authoritative: true
        }
    );
    let run = |args: &[&str]| timed(root, args, setting, seconds);
    let mut paths = Vec::new();
    let diff = output(
        root,
        &["diff", "--relative", "--name-status", "-z", base, "--", "."],
        setting,
        seconds,
    );
    let (code, bytes) = if authoritative {
        diff.map_err(|_| anyhow::anyhow!("git change discovery failed"))?
    } else {
        diff?
    };
    if authoritative && code != 0 {
        bail!("git diff failed while discovering changed files (rc={code})");
    }
    if code == 0 {
        let mut fields = bytes.split(|&b| b == 0).filter(|b| !b.is_empty());
        while let Some(status) = fields.next() {
            let count = if matches!(status.first(), Some(b'R' | b'C')) {
                2
            } else {
                1
            };
            for v in fields.by_ref().take(count) {
                if let Ok(p) = std::str::from_utf8(v) {
                    paths.push(p.to_owned());
                }
            }
        }
    }
    let installed = std::cell::LazyCell::new(|| installed::paths(root));
    if !paths.is_empty() {
        let (_, unknown) = run(&["ls-files", "--others", "--exclude-standard", "-z"])?;
        paths.extend(
            unknown
                .split(|&b| b == 0)
                .filter(|v| !v.is_empty())
                .filter_map(|b| std::str::from_utf8(b).ok())
                .filter(|p| !installed.contains(Path::new(p)))
                .map(str::to_owned),
        );
    }
    if paths.is_empty() {
        let (ok, status) = run(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ])?;
        if !ok {
            return Ok(Vec::new());
        }
        let (_, bytes) = run(&["rev-parse", "--show-prefix"])?;
        let prefix = String::from_utf8_lossy(&bytes).trim().to_owned();
        let mut fields = status.split(|&b| b == 0);
        while let Some(row) = fields.next() {
            if row.len() <= 3 {
                continue;
            }
            if let Ok(name) = std::str::from_utf8(&row[3..]) {
                let name = name.strip_prefix(&prefix).unwrap_or(name);
                if !row.starts_with(b"??") || !installed.contains(Path::new(name)) {
                    paths.push(name.to_owned());
                }
            }
            if row[..2].iter().any(|b| matches!(b, b'R' | b'C')) {
                fields.next();
            }
        }
    }
    let mut seen = HashSet::new();
    paths.retain(|p| seen.insert(p.clone()));
    Ok(paths)
}
