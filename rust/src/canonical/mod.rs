mod csharp;
pub mod database;
mod docs;
pub mod embeddings;
mod enrichment;
mod evidence;
pub mod forget;
mod hcl;
mod imports;
pub mod postprocess;
mod python_imports;
mod source;
mod yaml;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use crate::{graph::Graph, model::ParsedFile};
use imports::{import_target, typescript};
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
    let staging = graph.connection();
    let files: BTreeMap<String, (String, String)> = staging
        .prepare(
            "SELECT path,hash,facts FROM files
            WHERE (path NOT GLOB '*.yaml' AND path NOT GLOB '*.yml')
               OR length(json_extract(facts,'$.yaml.language')) > 0 ORDER BY path",
        )?
        .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
        .collect::<rusqlite::Result<_>>()?;
    let paths: BTreeSet<_> = files.keys().cloned().collect();
    let ts_paths = crate::tsconfig::TsPaths::load(&root, paths.iter());
    let writer = Writer {
        rust_modules: Default::default(),
        hcl: hcl::Modules::load(&root, staging)?,
        ts_paths,
        staging,
        root: &root,
        paths: &paths,
    };
    let mut manifest = blake3::Hasher::new();
    for (path, (hash, facts)) in &files {
        manifest
            .update(path.as_bytes())
            .update(&[0])
            .update(hash.as_bytes());
        // A dbt project can change a model without changing its SQL source bytes.
        if Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(crate::parser::sql::supports)
        {
            manifest.update(blake3::hash(facts.as_bytes()).as_bytes());
        }
    }
    let manifest = manifest.finalize().to_hex().to_string();
    let project_changes = projects.update_snapshot(&tx)?;
    let project_edit = project_changes.is_some()
        || explicit.as_ref().is_some_and(|paths| {
            paths.iter().any(|p| {
                Path::new(p)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("csproj"))
            })
        });
    let mut changed_files = Vec::new();
    let mut dependent_files = Vec::new();
    let mut communities_affected = false;
    let mut hcl_counts = hcl::Counts::default();
    let mut parsed = 0;
    let mut deleted = 0;
    let mut changed = false;
    let mut scoped_calls_resolved = 0;
    if full || metadata(&tx, "rust_source_manifest")?.as_deref() != Some(&manifest) {
        (parsed, deleted, communities_affected, hcl_counts) = writer.apply(&tx, &files, full)?;
        if !full {
            for (output, sql) in [
                (
                    &mut changed_files,
                    "SELECT file FROM original_changes ORDER BY file",
                ),
                (
                    &mut dependent_files,
                    "SELECT file FROM affected EXCEPT SELECT file FROM original_changes ORDER BY file",
                ),
            ] {
                let mut stmt = tx.prepare(sql)?;
                for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
                    output.push(
                        Path::new(&row?)
                            .strip_prefix(&root)?
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
        }
        changed = full || parsed != 0 || deleted != 0;
        set_metadata(&tx, "rust_source_manifest", &manifest)?;
        set_metadata(&tx, "rust_index_version", INDEX_VERSION)?;
    } else if project_edit {
        begin_edges(&tx)?;
    }
    if changed || project_edit {
        scoped_calls_resolved = csharp::rebind(&tx, staging, &root, full, project_edit)?;
    }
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
        set_metadata(&tx, "verified_file_count", &files.len().to_string())?;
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
        files: files.len() as i64,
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

impl Writer<'_> {
    fn apply(
        &self,
        tx: &Transaction<'_>,
        files: &BTreeMap<String, (String, String)>,
        full: bool,
    ) -> Result<(usize, usize, bool, hcl::Counts)> {
        begin_edges(tx)?;
        let mut communities_affected = false;
        let mut old = file_hashes(tx)?;
        let mut digests = BTreeMap::new();
        for (relative, (hash, facts)) in files {
            let absolute = self.root.join(relative);
            let path = absolute.to_str().context("non UTF-8 repository path")?;
            let data = fs::read(&absolute)?;
            ensure!(
                blake3::hash(&data).to_hex().as_str() == hash,
                "source changed while indexing: {relative}"
            );
            let sha = hex::encode(Sha256::digest(&data));
            let unchanged = old.remove(path).as_ref() == Some(&sha);
            let dbt_changed = if !full
                && unchanged
                && absolute
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(crate::parser::sql::supports)
            {
                let facts: ParsedFile = serde_json::from_str(facts)?;
                let is_model = facts
                    .sql
                    .declarations
                    .values()
                    .any(|d| d.extra["sql_kind"] == "dbt_model");
                let was_model = tx.query_row("SELECT EXISTS(SELECT 1 FROM nodes WHERE file_path=? AND json_extract(extra,'$.sql_kind')='dbt_model')",[path], |r| r.get::<_,bool>(0))?;
                is_model != was_model
            } else {
                false
            };
            if !unchanged || full || dbt_changed {
                if !full && !communities_affected {
                    communities_affected=tx.query_row("SELECT EXISTS(SELECT 1 FROM nodes WHERE file_path=? AND community_id IS NOT NULL)",[path], |r|r.get(0))?;
                }
                tx.execute("INSERT INTO affected VALUES(?)", [path])?;
            }
            digests.insert(relative.as_str(), sha);
        }
        let deleted = old.len();
        let remove_vectors = deleted > 0 && embeddings::has_table(tx)?;
        for path in old.keys() {
            if path.ends_with(".tf") || path.ends_with(".hcl") {
                tx.execute(
                    "DELETE FROM edges WHERE kind='REFERENCES' AND target_qualified IN
                    (SELECT qualified_name FROM nodes WHERE file_path=?)",
                    [path],
                )?;
            }
            if remove_vectors {
                tx.execute("DELETE FROM embeddings WHERE qualified_name IN(SELECT qualified_name FROM nodes WHERE file_path=?)",[path])?;
            }
            tx.execute("INSERT INTO affected VALUES(?)", [path])?;
        }
        tx.execute_batch("CREATE TEMP TABLE original_changes AS SELECT file FROM affected")?;
        if !full {
            typescript::dependents(tx)?;
            tx.execute_batch("WITH RECURSIVE deps(file) AS (
                SELECT file FROM original_changes WHERE file NOT IN (SELECT file FROM script_changes)
                UNION SELECT e.file_path FROM edges e JOIN deps d ON e.target_qualified=d.file
                   WHERE e.kind='IMPORTS_FROM'
            ) INSERT OR IGNORE INTO affected SELECT file FROM deps")?;
        }
        if !full {
            tx.execute_batch("INSERT OR IGNORE INTO affected
                SELECT file_path FROM nodes WHERE kind='File' AND language IN ('typescript','tsx','javascript')
                AND EXISTS(SELECT 1 FROM original_changes WHERE file LIKE '%/tsconfig.json' OR file LIKE '%/jsconfig.json')")?;
        }
        if !full {
            tx.execute_batch("INSERT OR IGNORE INTO affected
                SELECT e.file_path FROM original_changes c JOIN edges e INDEXED BY idx_edges_target_kind
                  ON e.target_qualified >= c.file || '::' AND e.target_qualified < c.file || ':;'
                WHERE lower(c.file) GLOB '*.java' AND e.kind='CALLS' AND
                  (json_extract(e.extra,'$.aop_resolved')=1 OR json_extract(e.extra,'$.spring_event_resolved')=1)")?;
            tx.execute_batch(
                "INSERT OR IGNORE INTO affected SELECT DISTINCT e.file_path FROM edges e
                JOIN nodes n ON n.qualified_name=e.file_path AND n.language='ruby'
                WHERE EXISTS (SELECT 1 FROM original_changes WHERE file GLOB '*.rb')
                  AND (e.kind='IMPORTS_FROM' OR json_extract(e.extra,'$.receiver_constant')=1)",
            )?;
        }
        if !full {
            postprocess::flow_changes::capture(tx, old.keys())?;
        }
        tx.execute(
            "DELETE FROM nodes WHERE file_path IN (SELECT file FROM original_changes)",
            [],
        )?;
        let mut affected: Vec<String> = tx
            .prepare("SELECT file FROM affected ORDER BY file")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if affected.is_empty() {
            return Ok((0, deleted, deleted > 0, hcl::Counts::default()));
        }
        if full
            && !self
                .root
                .ancestors()
                .any(|r| r.join(".git").exists() || r.join(".svn").exists())
        {
            crate::graph::discovery::order_unversioned(self.root, &mut affected)?;
        }
        let returns = evidence::ReturnIndex::read(self.staging)?;
        for absolute in &affected {
            let relative = Path::new(absolute)
                .strip_prefix(self.root)?
                .to_str()
                .context("non UTF-8 repository path")?;
            let Some((hash, facts)) = files.get(relative) else {
                continue;
            };
            let data = fs::read(absolute)?;
            ensure!(
                blake3::hash(&data).to_hex().as_str() == hash,
                "source changed while indexing: {relative}"
            );
            let facts: ParsedFile = serde_json::from_str(facts)?;
            let source = Source::from_snapshot(Path::new(relative), &data, &facts)?;
            self.materialize_file(tx, relative, &facts, &source, &digests[relative], &returns)?;
        }
        replace_edges(tx)?;
        let hcl_counts = self.hcl.rebind(tx, full)?;
        if !full {
            postprocess::flow_changes::remap(tx)?;
        }
        for path in old.keys() {
            tx.execute("DELETE FROM edges WHERE kind='IMPORTS_FROM' AND target_qualified=? AND json_extract(extra,'$.robot_setting')='resource'", [path])?;
        }
        Ok((
            if full { files.len() } else { affected.len() },
            deleted,
            communities_affected || deleted > 0,
            hcl_counts,
        ))
    }

    fn materialize_file(
        &self,
        tx: &Transaction<'_>,
        relative: &str,
        facts: &ParsedFile,
        source: &Source,
        sha: &str,
        returns: &evidence::ReturnIndex,
    ) -> Result<()> {
        let Self {
            rust_modules,
            hcl,
            staging,
            root,
            paths,
            ts_paths,
        } = self;
        let test_file = crate::model::test_file(relative, root.to_str());
        let full_path = root.join(relative);
        let path = full_path.to_str().context("non UTF-8 path")?;
        if source.language == "hcl" {
            hcl::declarations(tx, path, sha, source.lines, test_file, facts)?;
            return hcl.edges(tx, path, &facts.hcl);
        }
        if source.language == "yaml" {
            return yaml::materialize(tx, path, sha, source.lines, test_file, facts);
        }
        let notebook = facts.syntax.notebook.as_ref();
        if notebook.is_some_and(|n| n.kernel.is_empty()) {
            return Ok(());
        }
        write_node(
            tx,
            path,
            notebook.map_or(source.language, |n| &n.kernel),
            sha,
            NodeRow {
                test_file,
                name: path,
                qualified: path,
                literal_symbol: None,
                kind: "File",
                parent: None,
                start: 1,
                end: notebook.map_or(source.lines, |n| n.lines),
                declaration: None,
                extra: Some(if !facts.syntax.file.is_null() {
                    &facts.syntax.file
                } else {
                    &facts.json.file
                }),
            },
        )?;
        let qualify_symbol = |name: &str| {
            if facts.syntax.custom_language.is_some() {
                format!("{path}::{name}")
            } else {
                qualified(path, name)
            }
        };
        for symbol in &facts.symbols {
            let lexical = facts.syntax.custom_names.get(&symbol.name);
            let qn = qualify_symbol(&symbol.name);
            let identity = semantic_base(&symbol.name);
            let (parent, name) = identity
                .rsplit_once('.')
                .map_or((None, identity), |(p, n)| (Some(p), n));
            let json = facts.json.paths.get(&symbol.name);
            let (parent, name) = if let Some(spelling) = lexical {
                (spelling.parent.as_deref(), spelling.name.as_str())
            } else if let Some(name) = facts.syntax.display_names.get(&symbol.name) {
                (
                    facts
                        .syntax
                        .containers
                        .get(&symbol.name)
                        .filter(|_| source.language == "vbnet")
                        .map(String::as_str),
                    name.as_str(),
                )
            } else if source.language == "nix" {
                (None, identity)
            } else if json.is_some() {
                (None, symbol.name.strip_prefix("json:").unwrap_or(name))
            } else {
                (parent, name)
            };
            let cc = facts
                .cfamily
                .declarations
                .iter()
                .find(|d| d.identity == symbol.name && d.start == symbol.start_line);
            let (parent, name) =
                cc.map_or((parent, name), |d| (d.parent.as_deref(), d.name.as_str()));
            let sql = facts.sql.declarations.get(&symbol.name);
            let (parent, name) =
                sql.map_or((parent, name), |d| (d.parent.as_deref(), d.name.as_str()));
            let ruby = facts.ruby.names.get(&symbol.name);
            let (parent, name) =
                ruby.map_or((parent, name), |r| (r.parent.as_deref(), r.name.as_str()));
            let syntax = facts.syntax.declarations.get(&symbol.name);
            let syntax_decl = syntax.map(|d| Declaration {
                params: d.params.clone(),
                doc: d.doc.clone(),
                decorators: d.decorators.clone(),
                modifiers: d
                    .modifiers
                    .clone()
                    .or_else(|| (!d.decorators.is_empty()).then(|| d.decorators.join(","))),
                returns: d.returns.clone(),
            });
            let c_decl = cc.map(|d| Declaration {
                params: d.params.clone(),
                doc: d.doc.clone(),
                ..Default::default()
            });
            let details = source
                .declarations
                .get(&(symbol.start_line, name.to_owned()));
            let python = facts.python.definitions.get(&symbol.name);
            let go = facts.go.declarations.get(&symbol.name);
            let go_declaration = go.map(|d| Declaration {
                params: d.params.clone(),
                doc: d.doc.clone(),
                ..Default::default()
            });
            let enriched = python.map(|d| Declaration {
                params: d.params.clone(),
                returns: d.returns.clone(),
                modifiers: d.modifiers.clone(),
                decorators: d.decorators.clone(),
                doc: details.and_then(|s| s.doc.clone()),
            });
            write_node(
                tx,
                path,
                notebook
                    .and_then(|n| n.languages.get(&symbol.name))
                    .map_or(source.language, String::as_str),
                sha,
                NodeRow {
                    test_file,
                    name,
                    qualified: &qn,
                    literal_symbol: lexical.map(|n| match &n.parent {
                        Some(parent) => format!("{parent}.{}", n.name),
                        None => n.name.clone(),
                    }),
                    kind: &symbol.kind,
                    parent,
                    start: symbol.start_line,
                    end: symbol.end_line,
                    declaration: c_decl
                        .as_ref()
                        .or(go_declaration.as_ref())
                        .or(syntax_decl.as_ref())
                        .or(enriched.as_ref())
                        .or(details),
                    extra: go
                        .map(|d| &d.extra)
                        .or_else(|| sql.map(|d| &d.extra))
                        .or_else(|| syntax.map(|d| &d.extra))
                        .or_else(|| json.map(|p| &p.extra))
                        .or_else(|| facts.typescript.kinds.get(&symbol.name)),
                },
            )?;
            let container = if let Some(r) = ruby {
                Some(r.container.as_str())
            } else if let Some(c) = cc {
                c.container.as_deref()
            } else {
                facts
                    .syntax
                    .containers
                    .get(&symbol.name)
                    .map(String::as_str)
                    .or_else(|| json.and_then(|p| p.parent.as_deref()))
                    .or_else(|| {
                        facts
                            .typescript
                            .containers
                            .get(&symbol.name)
                            .map(String::as_str)
                    })
                    .or(parent)
            }
            .filter(|p| {
                !(symbol.kind == "Class"
                    && (source.language == "python"
                        || (source.language == "csharp"
                            && syntax.and_then(|d| d.extra["csharp_namespace"].as_str())
                                == Some(*p))))
            })
            .map(qualify_symbol)
            .unwrap_or_else(|| path.to_owned());
            if source.language != "rescript" || (parent.is_some() && symbol.kind != "Class") {
                edge(
                    tx,
                    "CONTAINS",
                    &container,
                    &qn,
                    path,
                    symbol.start_line,
                    None,
                )?;
            }
            if let Some(d) = cc {
                for base in &d.bases {
                    edge(tx, "INHERITS", &qn, base, path, symbol.start_line, None)?;
                }
            }
            if let Some(bases) = facts.typescript.bases.get(&symbol.name) {
                for base in bases {
                    edge(tx, "INHERITS", &qn, base, path, symbol.start_line, None)?;
                }
            }
            if let Some(d) = go {
                for base in &d.bases {
                    edge(tx, "INHERITS", &qn, base, path, symbol.start_line, None)?;
                }
            }
            if let Some(def) = python
                && symbol.kind == "Class"
            {
                for base in &def.bases {
                    edge(tx, "INHERITS", &qn, base, path, symbol.start_line, None)?;
                }
            }
        }
        for (line, module) in &facts.bash_imports {
            let full = root.join(relative);
            let path_from_caller = full.parent().unwrap_or(root).join(module);
            let target = path_from_caller.canonicalize().ok().filter(|p| p.is_file());
            import_edge(
                tx,
                path,
                target.as_deref().and_then(Path::to_str).unwrap_or(module),
                *line,
                &serde_json::json!({}),
                1,
            )?;
        }
        for (form, module, line) in &facts.ruby.imports {
            let (target, extra) =
                crate::parser::ruby::imports::resolve(root, relative, form, module, paths);
            import_edge(tx, path, &target, *line, &extra, 1)?;
        }
        for e in &facts.syntax.edges {
            let reference = ((source.language == "vbnet"
                && matches!(e.kind.as_str(), "IMPLEMENTS" | "INHERITS")
                && e.extra.get("vbnet_unresolved").is_none())
                || e.kind == "REFERENCES"
                    && matches!(source.language, "julia" | "verilog")
                    && facts.syntax.declarations.contains_key(&e.target))
            .then(|| qualified(path, &e.target));
            let robot = (source.language == "robot" && e.extra["robot_setting"] == "resource")
                .then(|| crate::parser::extensions::robot::resource(&full_path, &e.target));
            let snippet = (source.language == "liquid" && e.kind == "IMPORTS_FROM")
                .then(|| {
                    crate::parser::extensions::liquid::snippet(root, relative, &e.target, paths)
                })
                .flatten();
            let relative_import = e.kind == "IMPORTS_FROM"
                && (matches!(source.language, "nix" | "xslt" | "html")
                    || (source.language == "zig" && e.target.ends_with(".zig")));
            let local = relative_import
                .then(|| full_path.parent()?.join(&e.target).canonicalize().ok())
                .flatten()
                .filter(|p| {
                    p.is_file()
                        && (source.language != "xslt"
                            || p.strip_prefix(root)
                                .ok()
                                .and_then(Path::to_str)
                                .is_some_and(|r| paths.contains(r)))
                })
                .map(|p| p.to_string_lossy().into_owned());
            let php = (source.language == "php" && e.kind == "IMPORTS_FROM")
                .then(|| {
                    crate::parser::php::imports::local_file(root, relative, &e.target, |p| {
                        paths.contains(p)
                    })
                })
                .flatten()
                .map(|f| root.join(f).to_string_lossy().into_owned());
            tx.prepare_cached("INSERT INTO imported(kind,source,target,path,line,extra) VALUES(?,?,?,?,?,?) ON CONFLICT DO UPDATE SET extra=excluded.extra,occurrences=occurrences+1")?
                .execute(params![e.kind, qualified(path,&e.owner), robot.as_deref().or(snippet.as_deref()).or(php.as_deref()).or(local.as_deref()).or(reference.as_deref()).unwrap_or(&e.target), path, e.line as i64, e.extra.to_string()])?;
        }
        for (line, module) in &facts.cfamily.imports {
            edge(tx, "IMPORTS_FROM", path, module, path, *line, None)?;
        }
        for (line, table) in &facts.sql.tables {
            edge(tx, "IMPORTS_FROM", path, table, path, *line, None)?;
        }
        for (line, module) in &facts.go.imports {
            let target = crate::parser::go::package_dir(root, relative, module, paths);
            let extra = if target.is_some() {
                serde_json::json!({"import_scope":"package"})
            } else {
                serde_json::json!({})
            };
            import_edge(
                tx,
                path,
                target.as_deref().unwrap_or(module),
                *line,
                &extra,
                1,
            )?;
        }
        let script_targets = if typescript::script(source.language) {
            self.script_import_targets(relative, facts)?
        } else {
            BTreeMap::new()
        };
        for (caller, name, line) in &facts.typescript.references {
            let target = if facts
                .symbols
                .iter()
                .any(|s| s.name == *name && !s.name.contains('.'))
            {
                qualified(path, name)
            } else if let Some((_, target)) = script_targets.get(name) {
                target.clone()
            } else if let Some(binding) = facts.imports.iter().find(|b| b.local == *name) {
                import_target(relative, &binding.module, source.language, paths)
                    .or_else(|| ts_paths.resolve(relative, &binding.module, |p| paths.contains(p)))
                    .map(|f| qualified(&root.join(f).to_string_lossy(), &binding.imported))
                    .unwrap_or_else(|| name.clone())
            } else {
                continue;
            };
            edge(
                tx,
                "REFERENCES",
                &qualified(path, caller),
                &target,
                path,
                *line,
                None,
            )?;
        }
        let cargo = (source.language == "rust")
            .then(|| imports::rust::Project::load(root, &full_path, rust_modules))
            .flatten();
        for ((line, module), &occurrences) in &source.imports {
            let target = if source.language == "rust" {
                cargo
                    .as_ref()
                    .and_then(|project| project.resolve(module))
                    .map(|p| p.to_string_lossy().into_owned())
            } else {
                import_target(relative, module, source.language, paths)
                    .or_else(|| ts_paths.resolve(relative, module, |p| paths.contains(p)))
                    .map(|p| root.join(p).to_string_lossy().into_owned())
            }
            .unwrap_or_else(|| module.clone());
            let extra = source
                .import_details
                .extra(root, relative, module, &target, *line, paths);
            import_edge(tx, path, &target, *line, &extra, occurrences)?;
        }
        for (kind, from, to, line) in
            source
                .extra_edges
                .rows(root, relative, facts, paths, cargo.as_ref())
        {
            if kind == "IMPORTS_FROM" {
                let extra = source
                    .import_details
                    .extra(root, relative, "", &to, line, paths);
                import_edge(tx, &from, &to, line, &extra, 1)?;
            } else {
                edge(tx, kind, &from, &to, path, line, None)?;
            }
        }
        let evidence = evidence::CallEvidence::new(root, relative, facts, source, paths, returns);
        let mut write_call=tx.prepare_cached("INSERT INTO imported(kind,source,target,path,line,resolution,extra,occurrences) VALUES('CALLS',?,?,?,?,?,?,?)
            ON CONFLICT DO UPDATE SET extra=excluded.extra,occurrences=occurrences+excluded.occurrences")?;
        let rust_target = |raw: &str| {
            if source.language != "rust" {
                return None;
            }
            source
                .extra_edges
                .rust_scoped(raw, cargo.as_ref(), path)
                .or_else(|| source.extra_edges.rust_imported_call(raw, cargo.as_ref()))
        };
        let mut resolved = BTreeSet::new();
        // Brief reviews expose the first callers and tests in parser order.
        let mut stmt = staging.prepare_cached(
            "SELECT source,raw_target,line,target_file,target,occurrences,property_read FROM call_sites WHERE source_file=? ORDER BY rowid",
        )?;
        let mut rows = stmt.query([relative])?;
        while let Some(row) = rows.next()? {
            // Oracle routine calls are stored as bare candidates and ranked during postprocessing.
            if source.language == "sql" {
                break;
            }
            let caller: String = row.get(0)?;
            let raw: String = row.get(1)?;
            let line = usize::try_from(row.get::<_, i64>(2)?)?;
            let file: String = row.get(3)?;
            let symbol: String = row.get(4)?;
            let target = script_targets
                .get(&raw)
                .map(|(_, target)| target.clone())
                .or_else(|| rust_target(&raw))
                .unwrap_or_else(|| qualified(&root.join(&file).to_string_lossy(), &symbol));
            let extra = if row.get::<_, bool>(6)? {
                serde_json::json!({"python_property_read":true})
            } else {
                evidence.describe(&caller, &raw, line, Some((&file, &symbol)))
            };
            write_call.execute(params![
                qualified(path, &caller),
                target,
                path,
                line as i64,
                "direct",
                if extra.is_null() {
                    "{}".into()
                } else {
                    extra.to_string()
                },
                row.get::<_, i64>(5)?
            ])?;
            resolved.insert((caller, raw, line));
        }
        for call in &facts.calls {
            if !resolved.contains(&(call.caller.clone(), call.callee.clone(), call.line)) {
                if let Some(target) = rust_target(&call.callee) {
                    let extra = evidence.describe(&call.caller, &call.callee, call.line, None);
                    write_call.execute(params![
                        qualified(path, &call.caller),
                        target,
                        path,
                        call.line as i64,
                        "direct",
                        if extra.is_null() {
                            "{}".to_owned()
                        } else {
                            extra.to_string()
                        },
                        1
                    ])?;
                    continue;
                }
                let claim = script_targets
                    .get(&call.callee)
                    .cloned()
                    .or_else(|| source.claimed_call(root, relative, call, facts, paths));
                let bare = claim
                    .as_ref()
                    .map(|(name, _)| name.as_str())
                    .unwrap_or_else(|| call.callee.rsplit('.').next().unwrap_or(&call.callee));
                let mut extra = evidence.describe(&call.caller, &call.callee, call.line, None);
                if let Some((_, target)) = &claim {
                    extra["claimed_endpoint"] = serde_json::json!(target);
                }
                let bare = if facts.syntax.custom_language.is_some()
                    || matches!(
                        source.language,
                        "xslt" | "r" | "rescript" | "notebook" | "powershell" | "vbnet" | "robot"
                    ) {
                    call.callee.as_str()
                } else {
                    extra["csharp_raw_target"].as_str().unwrap_or(bare)
                };
                write_call.execute(params![
                    qualified(path, &call.caller),
                    bare,
                    path,
                    call.line as i64,
                    "unresolved",
                    if extra.is_null() {
                        "{}".into()
                    } else {
                        extra.to_string()
                    },
                    1
                ])?;
            }
        }
        Ok(())
    }
}
