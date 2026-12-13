use super::{INDEX_VERSION, needs_upgrade};
use crate::canonical::{index, postprocess::Level};
use crate::graph::Graph;
use anyhow::Result;
use rusqlite::Connection;
use std::fs;

const LEGACY_FULL: [(&str, i64); 7] = [
    ("6", 8),
    ("12", 10),
    ("14", 12),
    ("16", 14),
    ("18", 16),
    ("20", 18),
    ("22", 20),
];

#[test]
fn native_index_versions_are_canonical_and_pack_specific() -> Result<()> {
    assert!(!needs_upgrade(&INDEX_VERSION.to_string())?);
    for invalid in ["", "0", "01", "+1", "3 ", "unknown", "256"] {
        assert!(needs_upgrade(invalid).is_err(), "{invalid:?}");
    }
    assert!(needs_upgrade(&(super::FULL_INDEX_VERSION + 1).to_string()).is_err());
    for old in (1..5).chain((5..INDEX_VERSION).step_by(2)) {
        assert!(needs_upgrade(&old.to_string())?, "failed to refresh {old}");
    }
    for full in (6..=super::FULL_INDEX_VERSION).step_by(2) {
        let actual = needs_upgrade(&full.to_string());
        if cfg!(crg_full_grammars) {
            assert_eq!(actual?, full != INDEX_VERSION);
        } else {
            assert!(actual.is_err(), "accepted full index {full}");
        }
    }
    Ok(())
}

#[test]
fn upgrade_restores_csharp_call_sites_collapsed_by_the_previous_index() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = root.join(".code-review-graph/graph.db");
    fs::write(
        root.join("Offset.cs"),
        "class OffsetSpec { static void Ping() {}\nvoid TestPair() { Ping(); Ping(); } }\n",
    )?;
    index(&root, &db, true, Level::Full, false)?;
    let stored = Connection::open(&db)?;
    let sites = || -> Result<Vec<(String, i64)>> {
        Ok(stored
            .prepare(
                "SELECT kind,json_extract(extra,'$.source_offset') FROM edges
            WHERE kind IN ('CALLS','TESTED_BY') ORDER BY kind,2",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    };
    let expected = sites()?;
    assert_eq!(expected.len(), 4);
    stored.execute(
        "DELETE FROM edges WHERE json_extract(extra,'$.source_offset')=?",
        [expected[0].1],
    )?;
    assert_eq!(sites()?.len(), 2);
    let previous = if cfg!(crg_full_grammars) { "10" } else { "9" };
    stored.execute(
        "UPDATE metadata SET value=? WHERE key='rust_index_version'",
        [previous],
    )?;
    assert!(index(&root, &db, false, Level::Full, false)?.full);
    assert_eq!(sites()?, expected);
    assert!(!index(&root, &db, false, Level::Full, false)?.full);
    Ok(())
}

#[test]
fn upgrade_rebuilds_matching_hashes_and_retries_after_a_parse_failure() -> Result<()> {
    let mut versions = vec![
        ("1", 1),
        ("1", 2),
        ("2", 3),
        ("3", 4),
        ("4", 6),
        ("5", 7),
        ("11", 9),
        ("13", 11),
        ("15", 13),
        ("17", 15),
        ("19", 17),
        ("21", 19),
    ];
    if cfg!(crg_full_grammars) {
        versions.extend(LEGACY_FULL);
    }
    for (index_version, legacy_cache) in versions {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let db = root.join(".code-review-graph/graph.db");
        let cache = db.with_extension("rust-cache");
        let source = root.join("example.py");
        let program = "def process(): pass\ndef main(): process(); process()\n";
        fs::write(&source, program)?;
        index(&root, &db, true, Level::Full, false)?;
        let canonical = Connection::open(&db)?;
        canonical.execute(
            "UPDATE metadata SET value=? WHERE key='rust_index_version'",
            [index_version],
        )?;
        canonical.execute("DELETE FROM edges WHERE kind='CALLS'", [])?;
        let private = Connection::open(&cache)?;
        private.execute("UPDATE files SET facts='{}'", [])?;
        private.execute("DELETE FROM calls", [])?;
        if legacy_cache == 1 {
            private.execute("DROP TABLE call_sites", [])?;
        } else if legacy_cache < 9 {
            private.execute("ALTER TABLE call_sites DROP COLUMN property_read", [])?;
            private.execute("ALTER TABLE call_sites DROP COLUMN occurrences", [])?;
        }
        private.pragma_update(None, "user_version", legacy_cache)?;
        fs::write(&source, b"\xff")?;
        assert!(index(&root, &db, false, Level::Full, false).is_err());
        assert_eq!(
            crate::canonical::metadata(&canonical, "rust_index_version")?.as_deref(),
            Some(index_version)
        );
        assert_eq!(
            private.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            legacy_cache
        );
        assert_eq!(Graph::open_existing(&cache)?.stats()?.edges, 0);
        fs::write(&source, program)?;
        assert!(index(&root, &db, false, Level::Full, false)?.full);
        assert_eq!(
            crate::canonical::metadata(&canonical, "rust_index_version")?,
            Some(INDEX_VERSION.to_string())
        );
        assert_eq!(
            private.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            crate::graph::SCHEMA_VERSION
        );
        assert_eq!(
            private.query_row(
                "SELECT occurrences FROM call_sites WHERE raw_target='process'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            2
        );
        assert_eq!(
            Graph::open_existing(&cache)?.callees("example.py::main")?[0].name,
            "process"
        );
        assert_eq!(
            canonical.query_row(
                "SELECT count(*) FROM edges WHERE kind='CALLS' AND target_resolution='direct'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        assert_eq!(
            index(&root, &db, false, Level::Full, false)?.files_parsed,
            0
        );
    }
    Ok(())
}

#[test]
#[cfg(not(crg_full_grammars))]
fn compact_build_preserves_a_legacy_full_index() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = root.join(".code-review-graph/graph.db");
    fs::write(root.join("example.py"), "def target(): pass\n")?;
    index(&root, &db, true, Level::Full, false)?;
    let canonical = Connection::open(&db)?;
    let cache = db.with_extension("rust-cache");
    let private = Connection::open(&cache)?;
    for (public_version, private_version) in LEGACY_FULL {
        canonical.execute(
            "UPDATE metadata SET value=? WHERE key='rust_index_version'",
            [public_version],
        )?;
        private.pragma_update(None, "user_version", private_version)?;
        let Err(error) = index(&root, &db, false, Level::Full, false) else {
            panic!("a compact build must reject a full index");
        };
        assert!(error.to_string().contains("requires the full grammar pack"));
        assert!(Graph::open(&cache).is_err());
        assert_eq!(
            private.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            private_version
        );
        assert_eq!(
            crate::canonical::metadata(&canonical, "rust_index_version")?.as_deref(),
            Some(public_version)
        );
    }
    Ok(())
}

#[test]
fn proof_index_recovers_old_parser_facts_on_incremental_update() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = root.join("cache.sqlite");
    fs::write(
        root.join("example.py"),
        "def target(): pass\ndef outer(): target()\n",
    )?;
    let mut graph = Graph::open(&db)?;
    graph.sync(&root, true)?;
    let old = Connection::open(&db)?;
    old.execute("DELETE FROM calls", [])?;
    old.execute("UPDATE files SET facts='{}'", [])?;
    old.pragma_update(
        None,
        "user_version",
        if cfg!(crg_full_grammars) { 10 } else { 9 },
    )?;
    assert!(graph.callees("example.py::outer")?.is_empty());
    assert_eq!(graph.sync(&root, false)?.files_parsed, 1);
    assert_eq!(graph.callees("example.py::outer")?[0].name, "target");
    assert_eq!(
        old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        crate::graph::SCHEMA_VERSION
    );
    assert_eq!(graph.sync(&root, false)?.files_parsed, 0);
    Ok(())
}

#[test]
fn existing_public_index_drops_legacy_reexport_edges_on_upgrade() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = root.join(".code-review-graph/graph.db");
    let barrel = root.join("barrel.ts");
    let origin = root.join("origin.ts");
    fs::write(&origin, "export function work() {}")?;
    fs::write(&barrel, "export {work} from './origin'")?;
    index(&root, &db, true, Level::None, false)?;
    let canonical = Connection::open(&db)?;
    let old_version = if cfg!(crg_full_grammars) { "8" } else { "7" };
    canonical.execute(
        "UPDATE metadata SET value=? WHERE key='rust_index_version'",
        [old_version],
    )?;
    canonical.execute(
        "INSERT INTO edges(kind,source_qualified,target_qualified,file_path,line,extra,updated_at)
         VALUES('IMPORTS_FROM',?1,?2,?1,1,'{}',0)",
        [barrel.to_str().unwrap(), origin.to_str().unwrap()],
    )?;
    assert!(index(&root, &db, false, Level::None, false)?.full);
    assert_eq!(
        canonical.query_row(
            "SELECT count(*) FROM edges WHERE kind='IMPORTS_FROM'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    assert_eq!(
        index(&root, &db, false, Level::None, false)?.files_parsed,
        0
    );
    Ok(())
}
