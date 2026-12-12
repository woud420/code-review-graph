mod csharp;
pub mod database;
pub mod embeddings;
mod enrichment;
mod evidence;
pub mod forget;
mod hcl;
mod imports;
mod materialize;
pub mod postprocess;
mod python_imports;
mod source;
mod staging;
mod yaml;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{graph::Graph, model::ParsedFile};
use imports::import_target;
use source::{Declaration, Source};

#[derive(Debug)]
pub struct DiscoveryError {
    pub base: String,
    pub reason: String,
}

impl std::fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Incremental update failed: {}", self.reason)
    }
}

impl std::error::Error for DiscoveryError {}

pub struct IndexReport {
    pub base: Option<String>,
    pub jedi_enrichment: serde_json::Value,
    pub interrupted: bool,
    pub retraced_dirty_flows: bool,
    pub freshness_advanced: bool,
    pub communities_affected: bool,
    pub changed_files: Vec<String>,
    pub dependent_files: Vec<String>,
    pub effective_level: postprocess::Level,
    pub full: bool,
    pub files_parsed: usize,
    pub files_deleted: usize,
    pub updated_nodes: i64,
    pub updated_edges: i64,
    /// Parser edge occurrences in this build, before storage and postprocessing.
    pub emitted_edges: i64,
    pub nodes: i64,
    pub edges: i64,
    pub files: i64,
    pub postprocess: postprocess::Report,
    pub embeddings: embeddings::Refresh,
}

const INDEX_VERSION: &str = if cfg!(crg_full_grammars) { "14" } else { "13" };

pub(crate) fn read_only() -> bool {
    std::env::var("CRG_READ_ONLY").is_ok_and(|s| {
        matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

pub fn ensure_writable(path: &Path) -> Result<()> {
    if read_only() {
        ensure!(
            path.is_file(),
            "Error: No graph found at {}. Run `code-review-graph build` first.",
            path.display()
        );
        anyhow::bail!("attempt to write a readonly database");
    }
    Ok(())
}

struct WriteLock {
    file: File,
    owner: u32,
}

pub fn lock_for_review(db: &Path) -> Result<impl Drop> {
    WriteLock::acquire(db.parent().context("missing graph directory")?, true)
}

impl WriteLock {
    fn acquire(dir: &Path, wait: bool) -> Result<Self> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("write.lock"))?;
        Self::claim(file, wait)
    }

    fn claim(file: File, wait: bool) -> Result<Self> {
        if wait {
            file.lock()?;
        } else {
            match file.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => {
                    anyhow::bail!("another writer is using this graph")
                }
                Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
            }
        }
        let mut lock = Self {
            file,
            owner: std::process::id(),
        };
        lock.file.set_len(0)?;
        write!(lock.file, "{}", lock.owner)?;
        Ok(lock)
    }
}

impl Drop for WriteLock {
    fn drop(&mut self) {
        if self.owner == std::process::id() {
            let _ = self.file.set_len(0);
            // A fork can retain this open file description until its child execs.
            let _ = self.file.unlock();
        }
    }
}

#[cfg(unix)]
#[test]
fn releasing_a_writer_unlocks_a_description_still_held_by_a_child() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = File::create(dir.path().join("write.lock"))?;
    // A concurrent fork holds the same open file description until exec.
    let inherited = file.try_clone()?;
    let writer = WriteLock::claim(file, false)?;
    assert!(WriteLock::acquire(dir.path(), false).is_err());
    drop(writer);
    let next = WriteLock::acquire(dir.path(), false)?;
    drop(inherited);
    assert!(WriteLock::acquire(dir.path(), false).is_err());
    drop(next);
    Ok(())
}

fn metadata(db: &Connection, key: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT value FROM metadata WHERE key=?", [key], |r| {
            r.get(0)
        })
        .optional()?)
}

fn set_metadata(db: &Connection, key: &str, value: &str) -> Result<()> {
    db.execute(
        "INSERT INTO metadata VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        (key, value),
    )?;
    Ok(())
}

fn qualified(path: &str, name: &str) -> String {
    if name == "<module>" {
        path.to_owned()
    } else {
        format!("{path}::{name}")
    }
}

fn file_hashes(db: &Connection) -> Result<BTreeMap<String, String>> {
    Ok(db
        .prepare("SELECT file_path,file_hash FROM nodes WHERE kind='File'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub fn index(
    root: &Path,
    path: &Path,
    full: bool,
    level: postprocess::Level,
    wait: bool,
) -> Result<IndexReport> {
    index_with_embeddings(root, path, full, level, wait, None)
}

pub fn index_with_embeddings(
    root: &Path,
    path: &Path,
    full: bool,
    level: postprocess::Level,
    wait: bool,
    request: Option<(&str, &str)>,
) -> Result<IndexReport> {
    index_sources(
        root,
        path,
        full,
        level,
        wait,
        request,
        Sources::Repository(None),
    )
}

pub enum Sources<'a> {
    Repository(Option<bool>),
    Build {
        quiet: bool,
        enrich: Option<bool>,
        follow: Option<bool>,
        base: Option<&'a str>,
        recurse_submodules: Option<bool>,
    },
    Watching(&'a crate::graph::discovery::Inventory, &'a BTreeSet<String>),
}

pub fn index_sources(
    root: &Path,
    path: &Path,
    full: bool,
    level: postprocess::Level,
    wait: bool,
    request: Option<(&str, &str)>,
    sources: Sources<'_>,
) -> Result<IndexReport> {
    ensure_writable(path)?;
    let root = root.canonicalize()?;
    let dir = path.parent().context("missing graph directory")?;
    fs::create_dir_all(dir)?;
    database::permissions(path)?;
    if let Ok(mut ignore) = File::create_new(dir.join(".gitignore")) {
        let _ = ignore.write_all(b"# Auto-generated by code-review-graph \xe2\x80\x94 do not commit database files.\n# The graph.db contains absolute paths and code structure metadata.\n*\n");
    }
    let _lock = WriteLock::acquire(dir, wait)?;
    let quiet = matches!(sources, Sources::Build { quiet: true, .. });
    forget::migrate_legacy(&root, path, quiet)?;
    let mut db = Connection::open(path)?;
    database::validate(&db, path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let empty = tx.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table')",
        [],
        |r| r.get::<_, bool>(0),
    )?;
    let mut upgrade = false;
    if empty {
        tx.execute_batch(include_str!("schema.sql"))?;
        set_metadata(&tx, "schema_version", "15")?;
        set_metadata(&tx, "rust_index_version", INDEX_VERSION)?;
    } else {
        database::migrate::upgrade(&tx, quiet)?;
        ensure!(
            metadata(&tx, "schema_version")?.as_deref() == Some("15"),
            "unsupported graph schema"
        );
        if metadata(&tx, "rust_index_version")?.is_none() {
            let languages = crate::parser::custom::Registry::load(&root);
            let mut files =
                tx.prepare("SELECT DISTINCT coalesce(language, '') FROM nodes WHERE kind='File'")?;
            for entry in files.query_map([], |row| row.get::<_, String>(0))? {
                let name = entry?;
                ensure!(
                    languages.accepts_file_language(&name),
                    "this graph contains a language the native writer cannot update: {name}"
                );
            }
        } else {
            match metadata(&tx, "rust_index_version")?.as_deref() {
                Some("1" | "2" | "3" | "4" | "5" | "7" | "9" | "11") => upgrade = true,
                Some("6" | "8" | "10" | "12" | "13") if cfg!(crg_full_grammars) => upgrade = true,
                Some("6" | "8" | "10" | "12" | "14") if !cfg!(crg_full_grammars) => anyhow::bail!(
                    "this graph requires the full grammar pack; use a release build to update it"
                ),
                Some(INDEX_VERSION) => {}
                _ => anyhow::bail!("unsupported native index version"),
            }
        }
        database::verify_owner(&tx, &root)?;
    }

    let previous_state = metadata(&tx, "build_state")?;
    let interrupted = matches!(
        previous_state.as_deref(),
        Some("in-progress" | "postprocess-pending")
    );
    let requested = match &sources {
        Sources::Build { base, .. } => *base,
        _ => None,
    };
    let stored = metadata(&tx, "git_head_sha")?;
    let svn = crate::git::svn::working_copy(&root);
    let has_git = !svn && root.ancestors().any(|p| p.join(".git").exists());
    let base = requested.map(str::to_owned).or_else(|| {
        if has_git {
            stored.clone()
        } else {
            Some("HEAD~1".into())
        }
    });
    let has_nodes = tx.query_row("SELECT EXISTS(SELECT 1 FROM nodes)", [], |r| {
        r.get::<_, bool>(0)
    })?;
    let full = full
        || upgrade
        || empty
        || !has_nodes
        || previous_state.as_deref() == Some("in-progress")
        || (requested.is_none()
            && has_git
            && !stored.as_ref().is_some_and(|sha| {
                git(
                    &root,
                    &[
                        "rev-parse",
                        "--verify",
                        "--end-of-options",
                        &format!("{sha}^{{commit}}"),
                    ],
                )
                .is_some()
            }));
    let authoritative = has_git && stored.is_some() && base == stored;
    let explicit = if let Some(base) = requested
        .or(svn.then_some("HEAD~1"))
        .filter(|_| !full && matches!(sources, Sources::Build { .. }))
    {
        let valid = !base.starts_with('-')
            && !base.is_empty()
            && base
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.~^/@{}-".contains(&b));
        let paths = if valid || svn {
            crate::git::changed_paths(&root, base, crate::git::Scope::Update { authoritative })
        } else {
            eprintln!("WARNING: Invalid git ref rejected: {base}");
            Err(anyhow::anyhow!("invalid git diff base: {base}"))
        };
        Some(if authoritative {
            paths.map_err(|error| DiscoveryError {
                base: base.to_owned(),
                reason: error.to_string(),
            })?
        } else {
            paths.unwrap_or_default()
        })
    } else {
        None
    };
    let scope = if let Some(paths) = &explicit {
        let mut allowed = paths.iter().cloned().collect::<BTreeSet<_>>();
        allowed.extend(file_hashes(&tx)?.into_keys().filter_map(|p| {
            Path::new(&p)
                .strip_prefix(&root)
                .ok()
                .map(|v| v.to_string_lossy().into_owned())
        }));
        Some(allowed)
    } else {
        None
    };
    let mut graph = Graph::open(&path.with_extension("rust-cache"))?;
    let omitted = forget::unchanged_omissions(&tx, &root, full)?;
    let owned;
    let (inventory, deferred) = match &sources {
        Sources::Repository(follow) => {
            owned = crate::graph::discovery::Inventory::for_index(&root, *follow)?;
            (&owned, None)
        }
        Sources::Build {
            follow,
            recurse_submodules,
            ..
        } => {
            owned =
                crate::graph::discovery::Inventory::for_build(&root, *follow, *recurse_submodules)?;
            (&owned, None)
        }
        Sources::Watching(inventory, deferred) => (*inventory, Some(*deferred)),
    };
    let svn_inventory = if full && svn {
        crate::git::svn::tracked(&root)
    } else {
        None
    };
    let included = |path: &String| {
        svn_inventory
            .as_ref()
            .is_none_or(|listed| listed.contains(path))
            && !omitted.contains(path)
            && deferred.is_none_or(|excluded| !excluded.contains(path))
            && scope
                .as_ref()
                .is_none_or(|s| s.contains(path) || inventory.followed_files.contains(path))
    };
    let (_, projects) = graph.sync_paths(
        &root,
        full,
        inventory.files.iter().filter(|p| included(p)).cloned(),
    )?;
    let followed: Vec<_> = inventory
        .followed_files
        .iter()
        .filter(|p| included(p))
        .map(|p| root.join(p))
        .collect();
    for (key, empty, value) in [
        (
            "symlink_followed_files",
            followed.is_empty(),
            serde_json::to_string(&followed)?,
        ),
        (
            "symlink_followed_dirs",
            inventory.external_folders.is_empty(),
            serde_json::to_string(&inventory.external_folders)?,
        ),
    ] {
        if !empty || metadata(&tx, key)?.is_some() {
            set_metadata(&tx, key, &value)?;
        }
    }
    // Read the manifest and any subsequent facts from the same cache revision.
    let staging = graph.connection().unchecked_transaction()?;
    let manifest = staging::Manifest::read(&staging)?;
    let project_changes = projects.update_snapshot(&tx)?;
    let project_edit = project_changes.is_some()
        || explicit.as_ref().is_some_and(|paths| {
            paths.iter().any(|p| {
                Path::new(p)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("csproj"))
            })
        });
    let applied =
        if full || metadata(&tx, "rust_source_manifest")?.as_deref() != Some(&manifest.digest) {
            let applied = manifest.apply(&tx, &staging, &root, full)?;
            set_metadata(&tx, "rust_source_manifest", &manifest.digest)?;
            set_metadata(&tx, "rust_index_version", INDEX_VERSION)?;
            applied
        } else {
            if project_edit {
                begin_edges(&tx)?;
            }
            staging::Applied::default()
        };
    let staging::Applied {
        parsed,
        deleted,
        communities_affected,
        hcl: hcl_counts,
        mut changed_files,
        dependent_files,
    } = applied;
    let changed = full || parsed != 0 || deleted != 0;
    let scoped_calls_resolved = if changed || project_edit {
        csharp::rebind(&tx, &staging, &root, full, project_edit)?
    } else {
        0
    };
    staging.commit()?;
    if !full {
        changed_files.extend(project_changes.into_iter().flatten());
    }
    if changed {
        tx.execute("INSERT OR REPLACE INTO metadata VALUES('last_updated',strftime('%Y-%m-%dT%H:%M:%S','now','localtime'))",[])?;
        for (key, value) in [
            ("repo_root", root.to_str().context("non UTF-8 root")?),
            ("last_build_type", if full { "full" } else { "incremental" }),
            ("intentionally_incomplete", "0"),
            ("build_state", "postprocess-pending"),
            ("fts_state_synced", "2"),
        ] {
            set_metadata(&tx, key, value)?;
        }
        set_metadata(&tx, "verified_file_count", &manifest.len().to_string())?;
    }
    if !changed && authoritative && !matches!(&sources, Sources::Watching(..)) {
        tx.execute("INSERT OR REPLACE INTO metadata VALUES('last_updated',strftime('%Y-%m-%dT%H:%M:%S','now','localtime'))",[])?;
        set_metadata(&tx, "last_build_type", "incremental")?;
    }
    let mut freshness_advanced = false;
    if full || changed || authoritative {
        if svn {
            if let Some((branch, revision)) = crate::git::svn::info(&root) {
                if !branch.is_empty() {
                    set_metadata(&tx, "svn_branch", &branch)?;
                }
                if !revision.is_empty() {
                    set_metadata(&tx, "svn_revision", &revision)?;
                    freshness_advanced = true;
                }
            }
        } else if let Some(head) = git(&root, &["rev-parse", "--verify", "HEAD"]) {
            set_metadata(&tx, "git_head_sha", &head)?;
            freshness_advanced = true;
            if let Some(branch) = git(&root, &["rev-parse", "--abbrev-ref", "HEAD"]) {
                set_metadata(&tx, "git_branch", &branch)?;
            }
        }
    }
    if let Some(mut paths) = explicit {
        for path in changed_files {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        changed_files = paths;
    }
    let (updated_nodes, updated_edges) = if !full && changed {
        tx.query_row(
            "SELECT (SELECT count(*) FROM nodes WHERE file_path IN (SELECT file FROM affected)),
                    (SELECT count(*) FROM edges WHERE file_path IN (SELECT file FROM affected))",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
    } else {
        (0, 0)
    };
    let retraced_dirty_flows = !changed
        && level == postprocess::Level::Full
        && metadata(&tx, "csharp_flows_dirty")?.as_deref() == Some("1");
    let effective_level =
        if !changed && !interrupted && !retraced_dirty_flows && level == postprocess::Level::Full {
            postprocess::Level::Minimal
        } else {
            level
        };
    let (emitted_edges, parsed_scoped_calls) = if changed {
        tx.query_row(
            "SELECT coalesce(sum(occurrences),0),
                    count(*) FILTER (WHERE kind='CALLS' AND json_extract(extra,'$.scoped_resolved')=1
                        AND path IN (SELECT file_path FROM nodes WHERE kind='File' AND language IN ('csharp','php')))
             FROM imported",
            [],
            |r| Ok((r.get(0)?, r.get::<_, i64>(1)?)),
        )?
    } else {
        (0, 0)
    };
    let requested = match sources {
        Sources::Build { enrich, .. } => enrich,
        _ => None,
    };
    let python_changed = changed_files
        .iter()
        .chain(&dependent_files)
        .any(|path| path.ends_with(".py"));
    let python_resolution = if full || (changed && python_changed) {
        Some(python_imports::resolve(&tx)?)
    } else {
        None
    };
    let reparsed_python = changed_files
        .iter()
        .chain(&dependent_files)
        .any(|path| path.ends_with(".py") && root.join(path).is_file());
    let jedi_enrichment = if full || (changed && reparsed_python) {
        enrichment::run(&tx, &root, full, requested)?
    } else {
        serde_json::Value::Null
    };
    if changed {
        // The private index already knows name-based targets. Upstream exposes
        // bare endpoints until postprocessing, unless enrichment bound the call.
        tx.execute_batch(
            "UPDATE edges SET target_qualified=json_extract(extra,'$.bare_call_target'),
                extra=json_remove(extra,'$.bare_call_target')
            WHERE kind='CALLS' AND json_type(extra,'$.bare_call_target')='text'
            AND file_path IN (SELECT file FROM affected WHERE file GLOB '*.py');
            UPDATE edges SET source_qualified=json_extract(extra,'$.bare_tested_by_source'),
                extra=json_remove(extra,'$.bare_tested_by_source')
            WHERE kind='TESTED_BY' AND json_type(extra,'$.bare_tested_by_source')='text'
            AND file_path IN (SELECT file FROM affected WHERE file GLOB '*.py')",
        )?;
    }
    let mut postprocess = if changed || project_edit || effective_level != postprocess::Level::None
    {
        postprocess::process(&tx, effective_level, full)?
    } else {
        postprocess::Report::default()
    };
    postprocess.hcl = hcl_counts;
    postprocess.python = python_resolution;
    postprocess.scoped_calls_resolved +=
        usize::try_from(parsed_scoped_calls)? + scoped_calls_resolved;
    // The watcher refreshes derived rows outside the explicit build lifecycle.
    if matches!(sources, Sources::Watching(..)) {
        if let Some(state) = &previous_state {
            set_metadata(&tx, "build_state", state)?;
        } else {
            tx.execute("DELETE FROM metadata WHERE key='build_state'", [])?;
        }
    }
    let mut report = IndexReport {
        jedi_enrichment,
        embeddings: embeddings::Refresh::NotRequested,
        base: if full { None } else { base },
        interrupted,
        retraced_dirty_flows,
        freshness_advanced,
        communities_affected: communities_affected
            || !full && changed_files.iter().any(|p| !root.join(p).exists()),
        changed_files,
        dependent_files,
        effective_level,
        postprocess,
        full,
        files_parsed: parsed,
        files_deleted: deleted,
        updated_nodes,
        updated_edges,
        emitted_edges,
        files: manifest.len() as i64,
        nodes: tx.query_row("SELECT COUNT(*) FROM nodes", [], |r| r.get(0))?,
        edges: tx.query_row("SELECT COUNT(*) FROM edges", [], |r| r.get(0))?,
    };
    tx.commit()?;
    report.embeddings = embeddings::refresh(&mut db, request);
    Ok(report)
}

struct NodeRow<'a> {
    test_file: bool,
    name: &'a str,
    qualified: &'a str,
    literal_symbol: Option<String>,
    kind: &'a str,
    parent: Option<&'a str>,
    start: usize,
    end: usize,
    declaration: Option<&'a Declaration>,
    extra: Option<&'a serde_json::Value>,
}

fn semantic_base(identity: &str) -> &str {
    static SUFFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r":S[0-9a-f]{12}(?::(?:[2-9]|[1-9][0-9]+))?$").unwrap()
    });
    SUFFIX
        .find(identity)
        .map_or(identity, |suffix| &identity[..suffix.start()])
}

fn write_node(
    tx: &Transaction<'_>,
    path: &str,
    language: &str,
    hash: &str,
    node: NodeRow<'_>,
) -> Result<()> {
    let fallback = Declaration::default();
    let declaration = node.declaration.unwrap_or(&fallback);
    let doc = declaration.doc.as_deref();
    let mut extra = node
        .extra
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    if !declaration.decorators.is_empty() {
        extra.insert(
            "decorators".into(),
            serde_json::json!(declaration.decorators),
        );
    }
    if let Some(doc) = doc {
        extra.insert("docstring".into(), doc.into());
    }
    let extra = serde_json::Value::Object(extra).to_string();
    tx.prepare_cached("INSERT INTO nodes(kind,name,qualified_name,file_path,line_start,line_end,language,
        parent_name,params,return_type,modifiers,is_test,file_hash,extra,symbol,docstring,name_tokens,updated_at)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,unixepoch('subsec'))
        ON CONFLICT(qualified_name) DO UPDATE SET kind=excluded.kind,name=excluded.name,line_start=excluded.line_start,
        line_end=excluded.line_end,parent_name=excluded.parent_name,params=excluded.params,return_type=excluded.return_type,
        modifiers=excluded.modifiers,is_test=excluded.is_test,file_hash=excluded.file_hash,extra=excluded.extra,
        symbol=excluded.symbol,docstring=excluded.docstring,name_tokens=excluded.name_tokens,updated_at=excluded.updated_at
        WHERE nodes.file_hash!=excluded.file_hash")?
        .execute(params![node.kind,node.name,node.qualified,path,node.start as i64,node.end as i64,language,node.parent,
            declaration.params,declaration.returns,declaration.modifiers,node.test_file || node.kind=="Test",hash,extra,
            node.literal_symbol.as_deref().unwrap_or_else(||node.qualified.split_once("::").map_or(node.qualified,|(_,s)|semantic_base(s))),doc,index_tokens(node.name,node.kind,path,node.parent)])?;
    Ok(())
}

fn index_tokens(name: &str, kind: &str, path: &str, parent: Option<&str>) -> String {
    let stem = Path::new(path)
        .file_stem()
        .and_then(|p| p.to_str())
        .unwrap_or("");
    let mut tokens = Vec::new();
    for value in [
        if kind == "File" { "" } else { name },
        parent.unwrap_or(""),
        stem,
    ] {
        for word in value
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
        {
            let b = word.as_bytes();
            let cuts: Vec<_> = (1..b.len())
                .filter(|&i| {
                    b[i].is_ascii_uppercase()
                        && (b[i - 1].is_ascii_lowercase()
                            || b[i - 1].is_ascii_digit()
                            || (b[i - 1].is_ascii_uppercase()
                                && b.get(i + 1).is_some_and(u8::is_ascii_lowercase)))
                })
                .collect();
            if cuts.is_empty() {
                continue;
            }
            let mut start = 0;
            for end in cuts.into_iter().chain(std::iter::once(b.len())) {
                let part = &word[start..end];
                if !tokens.iter().any(|p: &&str| p.eq_ignore_ascii_case(part)) {
                    tokens.push(part);
                }
                start = end;
            }
        }
    }
    tokens.join(" ").chars().take(200).collect()
}

fn edge(
    tx: &Transaction<'_>,
    kind: &str,
    source: &str,
    target: &str,
    path: &str,
    line: usize,
    resolution: Option<&str>,
) -> Result<()> {
    tx.prepare_cached(
        "INSERT INTO imported(kind,source,target,path,line,resolution) VALUES(?,?,?,?,?,?)
        ON CONFLICT DO UPDATE SET occurrences=occurrences+1",
    )?
    .execute(params![kind, source, target, path, line as i64, resolution])?;
    Ok(())
}

fn import_edge(
    tx: &Transaction<'_>,
    path: &str,
    target: &str,
    line: usize,
    extra: &serde_json::Value,
    occurrences: i64,
) -> Result<()> {
    tx.prepare_cached("INSERT INTO imported(kind,source,target,path,line,extra,occurrences) VALUES('IMPORTS_FROM',?1,?2,?1,?3,?4,?5)
        ON CONFLICT DO UPDATE SET occurrences=occurrences+excluded.occurrences")?
        .execute(params![path,target,line as i64,extra.to_string(),occurrences])?;
    Ok(())
}

struct Writer<'a> {
    rust_modules: imports::rust::ModuleCache,
    hcl: hcl::Modules,
    ts_paths: crate::tsconfig::TsPaths,
    staging: &'a Connection,
    root: &'a Path,
    paths: &'a BTreeSet<String>,
}

fn begin_edges(tx: &Transaction) -> Result<()> {
    tx.execute_batch("CREATE TEMP TABLE affected(file TEXT PRIMARY KEY);
            CREATE TEMP TABLE imported(kind TEXT,source TEXT,target TEXT,path TEXT,line INTEGER,resolution TEXT,extra TEXT DEFAULT '{}', hcl_rebound INTEGER DEFAULT 0, occurrences INTEGER NOT NULL DEFAULT 1,
                source_offset INTEGER GENERATED ALWAYS AS (coalesce(json_extract(extra,'$.source_offset'),-1)) VIRTUAL,
                UNIQUE(kind,source,target,path,line,source_offset))")?;
    Ok(())
}

fn replace_edges(tx: &Transaction) -> Result<()> {
    tx.execute_batch("DELETE FROM edges WHERE file_path IN (SELECT file FROM affected);
            INSERT INTO imported(kind,source,target,path,line,occurrences,extra)
                SELECT 'TESTED_BY',e.target,e.source,e.path,e.line,e.occurrences,
                    CASE WHEN json_type(e.extra,'$.bare_call_target') IS NULL THEN e.extra
                         ELSE json_set(json_remove(e.extra,'$.bare_call_target'),'$.bare_tested_by_source',json_extract(e.extra,'$.bare_call_target')) END
                    FROM imported e
                JOIN nodes n ON n.qualified_name=e.source WHERE e.kind='CALLS' AND n.kind='Test' AND (n.language NOT IN ('rescript','vbnet') OR EXISTS(SELECT 1 FROM nodes f WHERE f.qualified_name=e.path AND f.is_test))
                ORDER BY e.rowid
                ON CONFLICT DO UPDATE SET occurrences=occurrences+excluded.occurrences;
            INSERT INTO edges(kind,source_qualified,target_qualified,file_path,line,target_resolution,extra,updated_at)
                SELECT kind,source,target,path,line,resolution,extra,unixepoch('subsec') FROM imported ORDER BY rowid")?;
    Ok(())
}
