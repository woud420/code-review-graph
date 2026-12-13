macro_rules! daemon_log { ($($arg:tt)*) => { super::log(format_args!($($arg)*)) }; }
use super::config::{Config, Repo, atomic_write, load, lock, log_file};
use super::{
    restart::{Backoff, Policy},
    watch::{self, health_file},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn read_pid(home: &Path) -> Option<u32> {
    fs::read_to_string(home.join("daemon.pid"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub(super) fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let result = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "stat="])
            .output();
        result.is_ok_and(|o| o.status.success() && !o.stdout.trim_ascii().starts_with(b"Z"))
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

pub(super) fn running(home: &Path) -> Result<Option<u32>> {
    let Some(pid) = read_pid(home) else {
        return Ok(None);
    };
    let lock_file = lock(home, "daemon.lock")?;
    match lock_file.try_lock() {
        Err(TryLockError::WouldBlock) => Ok(read_pid(home)),
        Err(TryLockError::Error(e)) => Err(e.into()),
        Ok(()) => {
            if alive(pid) {
                daemon_log!(
                    "INFO: PID file names live process {pid}, which is not this daemon (it holds no daemon lock); treating the file as stale"
                );
            }
            let _ = fs::remove_file(home.join("daemon.pid"));
            Ok(None)
        }
    }
}

fn self_command() -> Result<Command> {
    let exe = std::env::current_exe()?;
    let nested = exe.file_stem().is_some_and(|s| s == "code-review-graph");
    let mut cmd = Command::new(exe);
    if nested {
        cmd.arg("daemon");
    }
    Ok(cmd)
}

pub(super) fn start(home: &Path, foreground: bool) -> Result<()> {
    ensure!(running(home)?.is_none(), "Daemon is already running.");
    let config = load(home)?;
    if foreground {
        return serve(home, config);
    }
    fs::create_dir_all(&config.logs)?;
    let log = File::options()
        .create(true)
        .append(true)
        .open(log_file(&config, None)?)?;
    let mut cmd = self_command()?;
    cmd.args(["start", "--foreground"])
        .env("CRG_HOME", std::path::absolute(home)?)
        .stdin(Stdio::null())
        .stderr(log.try_clone()?)
        .stdout(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn()?;
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if read_pid(home) == Some(child.id()) {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            if running(home)?.is_some() {
                bail!("Daemon is already running.");
            }
            bail!("Daemon startup failed ({status})");
        }
        thread::sleep(Duration::from_millis(30));
    }
    let _ = child.kill();
    let _ = child.wait();
    bail!("Timed out waiting for daemon startup")
}

pub(super) fn stop(home: &Path) -> Result<bool> {
    let Some(pid) = running(home)? else {
        println!("Daemon is not running.");
        return Ok(false);
    };
    let token = fs::read_to_string(home.join("daemon.instance"))
        .context("daemon has no native control channel")?;
    ensure!(
        token
            .split_once('.')
            .is_some_and(|(p, _)| p.parse() == Ok(pid)),
        "daemon control channel does not match its PID"
    );
    println!("Stopping daemon (PID {pid})...");
    atomic_write(&home.join("daemon.stop"), token.as_bytes())?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if read_pid(home) != Some(pid) || running(home)?.is_none() {
            println!("Daemon stopped.");
            return Ok(true);
        }
        thread::sleep(Duration::from_millis(50));
    }
    bail!("Daemon PID {pid} did not acknowledge shutdown")
}

struct Worker {
    process: Child,
    started_at: Instant,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.process.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if matches!(self.process.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(30));
        }
        // Child is our unreaped handle, never a PID imported from a state file.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn spawn_watcher(home: &Path, c: &Config, repo: &Repo) -> Result<Worker> {
    crate::registry::register_repo(&repo.path, Some(repo.alias.clone()))?;
    fs::create_dir_all(&c.logs)?;
    let log = File::options()
        .append(true)
        .create(true)
        .open(log_file(c, Some(&repo.alias))?)?;
    let mut cmd = self_command()?;
    let process = cmd
        .arg("--crg-watch-worker")
        .arg(&repo.path)
        .env("CRG_HOME", std::path::absolute(home)?)
        .current_dir(&repo.path)
        .stdin(Stdio::piped())
        .stderr(log.try_clone()?)
        .stdout(log)
        .spawn()?;
    Ok(Worker {
        process,
        started_at: Instant::now(),
    })
}

struct WatchedRepo {
    path: PathBuf,
    worker: Option<Worker>,
    backoff: Backoff,
}

fn reconcile(
    home: &Path,
    c: &Config,
    children: &mut BTreeMap<String, WatchedRepo>,
    health_check: Option<&Policy>,
) -> Result<()> {
    children.retain(|alias, entry| {
        let keep = c
            .repos
            .iter()
            .any(|r| &r.alias == alias && r.path == entry.path);
        if !keep {
            let _ = fs::remove_file(health_file(home, &entry.path));
        }
        keep
    });
    for repo in &c.repos {
        let entry = match children.entry(repo.alias.clone()) {
            std::collections::btree_map::Entry::Vacant(slot) => slot.insert(WatchedRepo {
                path: repo.path.clone(),
                worker: None,
                backoff: Backoff::default(),
            }),
            std::collections::btree_map::Entry::Occupied(slot) => {
                let Some(policy) = health_check else {
                    continue;
                };
                let entry = slot.into_mut();
                let uptime = if let Some(worker) = &mut entry.worker {
                    if worker.process.try_wait()?.is_none() {
                        continue;
                    }
                    let uptime = worker.started_at.elapsed();
                    entry.worker = None;
                    let _ = fs::remove_file(health_file(home, &entry.path));
                    Some(uptime)
                } else {
                    None
                };
                let Some((attempt, delay)) = entry.backoff.retry(policy, Instant::now(), uptime)
                else {
                    continue;
                };
                daemon_log!(
                    "WARNING: Watcher for '{}' is dead — restarting (attempt {attempt}, next retry no sooner than {delay:.0}s)",
                    repo.alias
                );
                entry
            }
        };
        match spawn_watcher(home, c, repo) {
            Ok(worker) => entry.worker = Some(worker),
            Err(e) => {
                daemon_log!("WARNING: Could not start watcher '{}': {e:#}", repo.alias);
            }
        }
    }
    let state: BTreeMap<_, _> = children
        .iter()
        .filter_map(|(alias, entry)| {
            Some((
                alias,
                json!({"pid":entry.worker.as_ref()?.process.id(),"path":entry.path}),
            ))
        })
        .collect();
    atomic_write(&home.join("daemon-state.json"), serde_json::to_vec(&state)?)?;
    Ok(())
}

struct Session<'a> {
    home: &'a Path,
    _lock: File,
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        for name in [
            "daemon-state.json",
            "daemon.stop",
            "daemon.instance",
            "daemon.pid",
        ] {
            let _ = fs::remove_file(self.home.join(name));
        }
    }
}

fn serve(home: &Path, mut config: Config) -> Result<()> {
    let guard = lock(home, "daemon.lock")?;
    match guard.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => bail!("Daemon is already running."),
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    let _session = Session { home, _lock: guard };
    let pid = std::process::id();
    let token = format!(
        "{pid}.{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    atomic_write(&home.join("daemon.instance"), &token)?;
    let shutdown = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        signal_hook::flag::register(sig, Arc::clone(&shutdown))?;
    }
    atomic_write(&home.join("daemon.pid"), pid.to_string())?;
    daemon_log!("INFO: Starting daemon '{}'", config.name);
    let mut workers = BTreeMap::new();
    let policy = Policy::load();
    reconcile(home, &config, &mut workers, None)?;
    println!("Daemon started — watching {} repo(s)", config.repos.len());
    std::io::stdout().flush()?;
    const HEALTH_INTERVAL: Duration = Duration::from_secs(30);
    let mut next_health = Instant::now() + HEALTH_INTERVAL;
    let mut next_config = Instant::now() + Duration::from_secs(config.poll.max(1) as u64);
    let mut fingerprint = None;
    while !shutdown.load(Ordering::Relaxed) {
        if fs::read_to_string(home.join("daemon.stop")).ok().as_deref() == Some(token.as_str()) {
            break;
        }
        if Instant::now() >= next_config {
            let bytes = fs::read(home.join("watch.toml")).ok();
            if bytes != fingerprint {
                match load(home) {
                    Ok(c) => {
                        config = c;
                        fingerprint = bytes;
                        reconcile(home, &config, &mut workers, None)?;
                    }
                    Err(e) => daemon_log!("WARNING: Could not reload config: {e:#}"),
                }
            }
            next_config = Instant::now() + Duration::from_secs(config.poll.max(1) as u64);
        }
        if Instant::now() >= next_health {
            reconcile(home, &config, &mut workers, Some(&policy))?;
            next_health = Instant::now() + HEALTH_INTERVAL;
        }
        thread::sleep(Duration::from_millis(75));
    }
    let paths: Vec<_> = workers.values().map(|w| w.path.clone()).collect();
    drop(workers);
    for path in paths {
        let _ = fs::remove_file(health_file(home, &path));
    }
    daemon_log!("INFO: Daemon stopped");
    Ok(())
}

pub(super) fn worker(repo: &Path) -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    let closed = stop.clone();
    thread::spawn(move || {
        let mut buf = [0];
        let _ = std::io::stdin().read(&mut buf);
        closed.store(true, Ordering::Relaxed);
    });
    let database = std::env::var_os("CRG_DATA_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join(".code-review-graph"))
        .join("graph.db");
    watch::Session {
        root: repo.to_owned(),
        database,
        follow: crate::graph::discovery::follow_links(None),
        embedding: None,
    }
    .run(&stop, None)
}
