use super::*;
use std::path::Path;

fn db(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "CREATE TABLE nodes(id INTEGER PRIMARY KEY, qualified_name TEXT, kind TEXT);
         CREATE TABLE embeddings(qualified_name TEXT, provider TEXT, vector BLOB);
         INSERT INTO nodes VALUES (1,'a','Class'), (2,'b','Function'), (3,'c','Function');
         INSERT INTO embeddings VALUES ('a','one',zeroblob(8)), ('b','one',zeroblob(4)),
                                       ('c','one',zeroblob(8)), ('a','two',zeroblob(8));",
    )?;
    conn.execute(
        "UPDATE embeddings SET vector=? WHERE qualified_name='c'",
        [[1f32, 0.]
            .into_iter()
            .flat_map(f32::to_ne_bytes)
            .collect::<Vec<_>>()],
    )?;
    Ok(conn)
}

fn snapshot(path: &Path, cache: &mut Cache) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    cache.prepare_snapshot(&conn);
    conn.execute_batch("BEGIN DEFERRED; SELECT 1 FROM nodes")?;
    Ok(conn)
}

#[test]
fn snapshots_reuse_rows_until_a_concurrent_commit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("graph.db");
    let writer = db(&path)?;
    writer.execute_batch("PRAGMA journal_mode=WAL")?;
    let mut cache = Cache::default();
    let original = snapshot(&path, &mut cache)?;
    let first = cache.get(&original, "one", 2)?.unwrap();
    drop(original);
    let reader = snapshot(&path, &mut cache)?;
    let again = cache.get(&reader, "one", 2)?.unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    for kind in [None, Some("Function"), Some("Class")] {
        let query = [1., 0.];
        let cached = scoring::rank(&reader, "one", &query, kind, 3, Some(&first))?;
        assert_eq!(
            cached,
            scoring::rank(&reader, "one", &query, kind, 3, None)?
        );
        if kind.is_none() {
            assert_eq!(cached, [(3, 1.), (1, 0.), (2, 0.)]);
        }
    }
    writer.execute("DELETE FROM embeddings WHERE qualified_name='a'", [])?;
    assert!(cache.get(&reader, "one", 2)?.is_none());
    let fresh = snapshot(&path, &mut cache)?;
    assert_eq!(cache.get(&fresh, "one", 2)?.unwrap().len(), 2);
    assert!(cache.get(&reader, "one", 2)?.is_none());
    Ok(())
}

#[test]
fn private_and_uncommitted_rows_never_enter_shared_cache() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut cache = Cache::default();
    let conn = db(&dir.path().join("graph.db"))?;
    assert!(
        cache
            .get(&Connection::open_in_memory()?, "one", 2)?
            .is_none()
    );
    let old = cache.get(&conn, "one", 2)?.unwrap();
    conn.execute_batch("BEGIN; DELETE FROM embeddings")?;
    assert!(cache.get(&conn, "one", 2)?.is_none());
    conn.execute_batch("ROLLBACK")?;
    assert!(Arc::ptr_eq(&old, &cache.get(&conn, "one", 2)?.unwrap()));
    Ok(())
}

#[test]
fn replacing_the_database_isolates_the_original_connection() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut cache = Cache::default();
    let path = dir.path().join("graph.db");
    let old = db(&path)?;
    assert_eq!(cache.get(&old, "one", 2)?.unwrap().len(), 3);
    let replacement = dir.path().join("replacement.db");
    db(&replacement)?.execute("DELETE FROM embeddings", [])?;
    std::fs::rename(replacement, &path)?;
    assert!(cache.get(&old, "one", 2)?.is_none());
    assert!(
        cache
            .get(&Connection::open(&path)?, "one", 2)?
            .unwrap()
            .is_empty()
    );
    Ok(())
}

#[test]
fn cache_is_bounded_by_recent_files_providers_and_dimensions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut cache = Cache::default();
    let conn = db(&dir.path().join("graph.db"))?;
    let first = cache.get(&conn, "one", 2)?.unwrap();
    assert_eq!(cache.get(&conn, "two", 2)?.unwrap().len(), 1);
    for dims in 3..=6 {
        let different = cache.get(&conn, "one", dims)?.unwrap();
        assert!(!Arc::ptr_eq(&first, &different));
    }
    assert_eq!(cache.entries.len(), CAPACITY);
    assert!(!Arc::ptr_eq(&first, &cache.get(&conn, "one", 2)?.unwrap()));
    for n in 0..CAPACITY {
        let other = db(&dir.path().join(format!("{n}.db")))?;
        cache.get(&other, "one", 2)?;
    }
    assert_eq!(cache.watchers.len(), CAPACITY);
    assert!(cache.watchers.iter().all(|w| w.conn.path() != conn.path()));
    Ok(())
}

#[test]
fn cache_opt_in_controls_the_reader_snapshot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("graph.db");
    db(&path)?;
    let read = || {
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        super::super::prepare_snapshot(&conn);
        conn.execute_batch("BEGIN DEFERRED")?;
        get(&conn, "one", 2)
    };
    let first = read()?;
    let again = read()?;
    if std::env::var("CRG_VECTOR_CACHE").unwrap_or_default().trim() == "1"
        && !crate::canonical::read_only()
    {
        assert!(Arc::ptr_eq(&first.unwrap(), &again.unwrap()));
    } else {
        assert!(first.is_none() && again.is_none());
    }
    Ok(())
}
