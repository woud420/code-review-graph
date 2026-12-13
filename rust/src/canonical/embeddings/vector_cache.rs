use super::scoring::{self, Vector};
use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, Mutex};

const CAPACITY: usize = 4;
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

#[derive(Default)]
struct Cache {
    generation: i64,
    watchers: VecDeque<Watcher>,
    entries: VecDeque<Entry>,
}

struct Watcher {
    conn: Connection,
    version: i64,
    generation: i64,
}

struct Entry {
    generation: i64,
    provider: String,
    dims: usize,
    rows: Arc<[Vector]>,
}

pub(super) fn enabled() -> bool {
    std::env::var("CRG_VECTOR_CACHE").is_ok_and(|v| v.trim() == "1")
}

#[cfg(unix)]
fn current_file(conn: &Connection) -> bool {
    let mut moved = -1;
    conn.file_control(
        rusqlite::DEFAULT_NAME,
        rusqlite::FileControl::HasMoved(&mut moved),
    )
    .is_ok()
        && moved == 0
}

#[cfg(not(unix))]
fn current_file(_: &Connection) -> bool {
    false
}

// A read transaction can hold a snapshot older than the watcher's current version.
// Carry its generation in the reader's temp schema so an intervening commit forces
// a streamed read from the original snapshot, never a cache hit or publication.
pub(super) fn prepare_snapshot(conn: &Connection) {
    if let Ok(mut cache) = CACHE.lock() {
        cache.prepare_snapshot(conn);
    }
}

pub(super) fn get(conn: &Connection, provider: &str, dims: usize) -> Result<Option<Arc<[Vector]>>> {
    if enabled()
        && let Ok(mut cache) = CACHE.lock()
    {
        return cache.get(conn, provider, dims);
    }
    Ok(None)
}

impl Cache {
    fn prepare_snapshot(&mut self, conn: &Connection) {
        if let Some(generation) = self.generation(conn) {
            let _ = conn.execute(
                "CREATE TEMP TABLE crg_vector_snapshot AS SELECT ? AS generation",
                [generation],
            );
        }
    }

    fn discard(&mut self, generation: i64) {
        self.entries.retain(|e| e.generation != generation);
    }

    // PRAGMA data_version is comparable only on the same long-lived connection.
    fn generation(&mut self, reader: &Connection) -> Option<i64> {
        let path = reader.path().filter(|path| !path.is_empty())?;
        let existing = self
            .watchers
            .iter()
            .position(|w| w.conn.path() == Some(path))
            .and_then(|pos| self.watchers.remove(pos));
        let mut watcher = match existing {
            Some(w) if current_file(&w.conn) => w,
            stale => {
                if let Some(w) = stale {
                    self.discard(w.generation);
                }
                let conn =
                    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
                Watcher {
                    conn,
                    version: -1,
                    generation: 0,
                }
            }
        };
        let version = watcher
            .conn
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .ok()?;
        if version != watcher.version {
            self.discard(watcher.generation);
            self.generation += 1;
            watcher.generation = self.generation;
            watcher.version = version;
        }
        let generation = watcher.generation;
        self.watchers.push_back(watcher);
        if self.watchers.len() > CAPACITY
            && let Some(w) = self.watchers.pop_front()
        {
            self.discard(w.generation);
        }
        current_file(reader).then_some(generation)
    }

    fn get(
        &mut self,
        conn: &Connection,
        provider: &str,
        dims: usize,
    ) -> Result<Option<Arc<[Vector]>>> {
        if conn.is_busy() || (!conn.is_autocommit() && !conn.is_readonly(rusqlite::MAIN_DB)?) {
            return Ok(None);
        }
        let Some(generation) = self.generation(conn) else {
            return Ok(None);
        };
        if !conn.is_autocommit() {
            let pinned = conn.query_row(
                "SELECT generation FROM temp.crg_vector_snapshot",
                [],
                |row| row.get::<_, i64>(0),
            );
            if pinned.ok() != Some(generation) {
                return Ok(None);
            }
        }
        let entry =
            if let Some(pos) = self.entries.iter().position(|e| {
                e.generation == generation && e.provider == provider && e.dims == dims
            }) {
                self.entries.remove(pos).unwrap()
            } else {
                let rows = scoring::load(conn, provider, dims)?;
                Entry {
                    generation,
                    provider: provider.to_owned(),
                    dims,
                    rows: rows.into(),
                }
            };
        let rows = Arc::clone(&entry.rows);
        self.entries.push_back(entry);
        if self.entries.len() > CAPACITY {
            self.entries.pop_front();
        }
        Ok(Some(rows))
    }
}

#[cfg(all(test, unix))]
mod tests;
