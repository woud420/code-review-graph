use crate::{canonical::Source, model::ParsedFile};
use anyhow::{Context, Result, ensure};
use rayon::{ThreadPool, ThreadPoolBuilder, prelude::*};
use rusqlite::Connection;
use std::{collections::BTreeMap, fs, path::Path, sync::LazyLock};

pub(super) fn read_source(path: &Path, relative: &str, hash: &str) -> Result<Vec<u8>> {
    let data = fs::read(path)?;
    ensure!(
        blake3::hash(&data).to_hex().as_str() == hash,
        "source changed while indexing: {relative}"
    );
    Ok(data)
}

pub(super) fn read_facts(staging: &Connection, relative: &str) -> Result<ParsedFile> {
    let mut query = staging.prepare_cached("SELECT facts FROM files WHERE path=?")?;
    let mut rows = query.query([relative])?;
    let row = rows.next()?.context("missing staged file")?;
    Ok(serde_json::from_str(row.get_ref(0)?.as_str()?)?)
}

struct Snapshot<'a> {
    relative: &'a str,
    data: Vec<u8>,
    sha: &'a str,
    facts: ParsedFile,
}

impl Snapshot<'_> {
    fn source(&self) -> Result<Source<'_>> {
        Source::from_snapshot(Path::new(self.relative), &self.data, &self.facts)
    }
}

// Bound concurrent syntax trees across all repositories watched by a single process.
fn parsers(files: usize) -> Result<Option<&'static ThreadPool>> {
    static COUNT: LazyLock<i64> = LazyLock::new(|| {
        let available = std::thread::available_parallelism().map_or(4, usize::from);
        crate::config::env_int("CRG_PARSE_WORKERS", available.min(8) as i64)
    });
    static PARSERS: LazyLock<Option<ThreadPool>> = LazyLock::new(|| {
        ThreadPoolBuilder::new()
            .num_threads(*COUNT as usize)
            .build()
            .ok()
    });
    if *COUNT == 1 || crate::config::serial_parse(files) {
        return Ok(None);
    }
    ensure!(*COUNT > 0, "max_workers must be greater than 0");
    Ok(PARSERS.as_ref())
}

pub(super) fn visit(
    staging: &Connection,
    root: &Path,
    affected: &[String],
    digests: &BTreeMap<&str, (&str, String)>,
    mut write: impl FnMut(&str, &ParsedFile, &Source, &str) -> Result<()>,
) -> Result<()> {
    // Only source preparation can run in parallel. Keep SQLite on the caller
    // thread and consume results in manifest order to preserve IDs and errors.
    let pool = parsers(affected.len())?;
    let batch_size = pool.map_or(1, |pool| pool.current_num_threads() * 2);
    for batch in affected.chunks(batch_size) {
        let mut files = Vec::with_capacity(batch.len());
        let loaded = batch.iter().try_for_each(|absolute| -> Result<()> {
            let path = Path::new(absolute);
            let relative = path
                .strip_prefix(root)?
                .to_str()
                .context("non UTF-8 repository path")?;
            if let Some((hash, sha)) = digests.get(relative) {
                files.push(Snapshot {
                    relative,
                    data: read_source(path, relative, hash)?,
                    sha,
                    facts: read_facts(staging, relative)?,
                });
            }
            Ok(())
        });
        if let Some(pool) = pool
            && files.len() > 1
        {
            let sources =
                pool.install(|| files.par_iter().map(Snapshot::source).collect::<Vec<_>>());
            for (file, source) in files.iter().zip(sources) {
                write(file.relative, &file.facts, &source?, file.sha)?;
            }
        } else {
            for file in files {
                write(file.relative, &file.facts, &file.source()?, file.sha)?;
            }
        }
        // Earlier parse and write errors take precedence over a later failed read.
        loaded?;
    }
    Ok(())
}

#[test]
fn parser_pool_limits() -> Result<()> {
    assert!(parsers(7)?.is_none());
    let pool = parsers(8)?;
    if crate::config::serial_parse(8) {
        assert!(pool.is_none());
    } else if let Some(expected) = std::env::var("CRG_PARSE_WORKERS")
        .ok()
        .and_then(|n| n.trim().parse::<usize>().ok())
    {
        assert_eq!(pool.map_or(1, ThreadPool::current_num_threads), expected);
    }
    Ok(())
}

#[test]
fn ordered_writes_stop_at_the_first_error() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let staging = Connection::open_in_memory()?;
    staging.execute_batch("CREATE TABLE files(path TEXT PRIMARY KEY, facts TEXT)")?;
    let data = "def f(): pass\n";
    let hash = blake3::hash(data.as_bytes()).to_hex().to_string();
    let facts = serde_json::to_string(&ParsedFile::default())?;
    let mut digests = BTreeMap::new();
    let mut affected = Vec::new();
    for name in ["one.py", "deleted.py", "two.py", "stale.py", "last.py"] {
        let file = dir.path().join(name);
        affected.push(file.to_string_lossy().into_owned());
        if name == "deleted.py" {
            continue;
        }
        fs::write(&file, if name == "stale.py" { "changed" } else { data })?;
        staging.execute("INSERT INTO files VALUES(?,?)", [name, &facts])?;
        digests.insert(name, (hash.as_str(), name.to_owned()));
    }
    let mut written = Vec::new();
    let err = visit(
        &staging,
        dir.path(),
        &affected,
        &digests,
        |name, _, source, sha| {
            assert_eq!(name, sha);
            assert_eq!(source.language, "python");
            written.push(name.to_owned());
            Ok(())
        },
    )
    .unwrap_err();
    assert_eq!(written, ["one.py", "two.py"]);
    assert_eq!(err.to_string(), "source changed while indexing: stale.py");
    let err = visit(
        &staging,
        dir.path(),
        &affected,
        &digests,
        |name, _, _, _| anyhow::bail!("failed to write {name}"),
    )
    .unwrap_err();
    assert_eq!(err.to_string(), "failed to write one.py");
    Ok(())
}
