use super::{
    Source, Writer, begin_edges, embeddings, evidence, file_hashes, hcl, imports::typescript,
    postprocess, replace_edges,
};
use crate::model::ParsedFile;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Transaction};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

pub(super) struct Manifest {
    pub digest: String,
    hashes: BTreeMap<String, String>,
}

#[derive(Default)]
pub(super) struct Applied {
    pub parsed: usize,
    pub deleted: usize,
    pub communities_affected: bool,
    pub hcl: hcl::Counts,
    pub changed_files: Vec<String>,
    pub dependent_files: Vec<String>,
}

fn is_sql(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(crate::parser::sql::supports)
}

fn read_source(path: &Path, relative: &str, hash: &str) -> Result<Vec<u8>> {
    let data = fs::read(path)?;
    ensure!(
        blake3::hash(&data).to_hex().as_str() == hash,
        "source changed while indexing: {relative}"
    );
    Ok(data)
}

fn read_facts(staging: &Connection, relative: &str) -> Result<ParsedFile> {
    let mut query = staging.prepare_cached("SELECT facts FROM files WHERE path=?")?;
    let mut rows = query.query([relative])?;
    let row = rows.next()?.context("missing staged file")?;
    Ok(serde_json::from_str(row.get_ref(0)?.as_str()?)?)
}

fn model_changed(tx: &Transaction<'_>, path: &str, facts: &ParsedFile) -> Result<bool> {
    let is_model = facts
        .sql
        .declarations
        .values()
        .any(|d| d.extra["sql_kind"] == "dbt_model");
    let was_model: bool = tx.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM nodes WHERE file_path=? AND json_extract(extra,'$.sql_kind')='dbt_model')",
    )?.query_row([path], |r| r.get(0))?;
    Ok(is_model != was_model)
}

impl Manifest {
    pub fn read(staging: &Connection) -> Result<Self> {
        let mut digest = blake3::Hasher::new();
        let mut hashes = BTreeMap::new();
        let mut query = staging.prepare(
            "SELECT path,hash FROM files
             WHERE (path NOT GLOB '*.yaml' AND path NOT GLOB '*.yml')
                OR length(json_extract(facts,'$.yaml.language')) > 0 ORDER BY path",
        )?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let hash: String = row.get(1)?;
            digest
                .update(path.as_bytes())
                .update(&[0])
                .update(hash.as_bytes());
            // A dbt project can change a model without changing its SQL source bytes.
            if is_sql(Path::new(&path)) {
                let facts: String = staging
                    .prepare_cached("SELECT facts FROM files WHERE path=?")?
                    .query_row([&path], |r| r.get(0))?;
                digest.update(blake3::hash(facts.as_bytes()).as_bytes());
            }
            hashes.insert(path, hash);
        }
        Ok(Self {
            digest: digest.finalize().to_hex().to_string(),
            hashes,
        })
    }

    pub fn len(&self) -> usize {
        self.hashes.len()
    }

    pub fn apply(
        &self,
        tx: &Transaction<'_>,
        staging: &Connection,
        root: &Path,
        full: bool,
        sources: &super::Sources<'_>,
    ) -> Result<Applied> {
        begin_edges(tx)?;
        let mut result = Applied::default();
        let mut old = file_hashes(tx)?;
        let mut digests = BTreeMap::new();
        for (relative, hash) in &self.hashes {
            let absolute = root.join(relative);
            let path = absolute.to_str().context("non UTF-8 repository path")?;
            let data = read_source(&absolute, relative, hash)?;
            let sha = hex::encode(Sha256::digest(&data));
            let unchanged = old.remove(path).as_ref() == Some(&sha);
            let dbt_changed = !full
                && unchanged
                && is_sql(&absolute)
                && model_changed(tx, path, &read_facts(staging, relative)?)?;
            if !unchanged || full || dbt_changed {
                if !full && !result.communities_affected {
                    result.communities_affected = tx.query_row("SELECT EXISTS(SELECT 1 FROM nodes WHERE file_path=? AND community_id IS NOT NULL)",[path], |r|r.get(0))?;
                }
                tx.execute("INSERT INTO affected VALUES(?)", [path])?;
            }
            digests.insert(relative.as_str(), (hash.as_str(), sha));
        }
        result.deleted = old.len();
        result.communities_affected |= result.deleted > 0;
        let remove_vectors = result.deleted > 0 && embeddings::has_table(tx)?;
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
            expand_dependents(tx)?;
            // Live indexes refresh aliases immediately. The upstream update command
            // only reparses changed sources and their graph dependents.
            if !matches!(sources, super::Sources::Build { .. }) {
                tx.execute_batch("INSERT OR IGNORE INTO affected
                    SELECT file_path FROM nodes WHERE kind='File' AND language IN ('typescript','tsx','javascript')
                    AND EXISTS(SELECT 1 FROM original_changes WHERE file LIKE '%/tsconfig.json'
                        OR file LIKE '%/tsconfig.app.json' OR file LIKE '%/jsconfig.json')")?;
            }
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
        if !affected.is_empty() {
            let paths = self.hashes.keys().cloned().collect();
            let writer = Writer::new(root, staging, &paths)?;
            if full
                && !root
                    .ancestors()
                    .any(|r| r.join(".git").exists() || r.join(".svn").exists())
            {
                crate::graph::discovery::order_unversioned(root, &mut affected)?;
            }
            result.hcl = writer.materialize_affected(tx, &affected, &digests, full)?;
            if !full {
                postprocess::flow_changes::remap(tx)?;
            }
            for path in old.keys() {
                tx.execute("DELETE FROM edges WHERE kind='IMPORTS_FROM' AND target_qualified=? AND json_extract(extra,'$.robot_setting')='resource'", [path])?;
            }
            result.parsed = if full { self.len() } else { affected.len() };
        }
        if !full {
            for (output, sql) in [
                (
                    &mut result.changed_files,
                    "SELECT file FROM original_changes ORDER BY file",
                ),
                (
                    &mut result.dependent_files,
                    "SELECT file FROM affected EXCEPT SELECT file FROM original_changes ORDER BY file",
                ),
            ] {
                let mut stmt = tx.prepare(sql)?;
                for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
                    output.push(
                        Path::new(&row?)
                            .strip_prefix(root)?
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
        }
        Ok(result)
    }
}

impl Writer<'_> {
    fn materialize_affected(
        &self,
        tx: &Transaction<'_>,
        affected: &[String],
        digests: &BTreeMap<&str, (&str, String)>,
        full: bool,
    ) -> Result<hcl::Counts> {
        let returns = evidence::ReturnIndex::read(self.staging)?;
        for absolute in affected {
            let relative = Path::new(absolute)
                .strip_prefix(self.root)?
                .to_str()
                .context("non UTF-8 repository path")?;
            let Some((hash, sha)) = digests.get(relative) else {
                continue;
            };
            let data = read_source(Path::new(absolute), relative, hash)?;
            let facts = read_facts(self.staging, relative)?;
            let source = Source::from_snapshot(Path::new(relative), &data, &facts)?;
            self.materialize_file(tx, relative, &facts, &source, sha, &returns)?;
        }
        replace_edges(tx)?;
        self.hcl.rebind(tx, full)
    }
}

fn expand_dependents(tx: &Transaction<'_>) -> Result<()> {
    typescript::dependents(tx)?;
    tx.execute_batch("WITH RECURSIVE deps(file) AS (
                SELECT file FROM original_changes WHERE file NOT IN (SELECT file FROM script_changes)
                UNION SELECT e.file_path FROM edges e JOIN deps d ON e.target_qualified=d.file
                   WHERE e.kind='IMPORTS_FROM'
            ) INSERT OR IGNORE INTO affected SELECT file FROM deps")?;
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
    Ok(())
}

#[test]
fn manifest_tracks_dbt_context_and_filters_unrecognized_yaml() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        r#"CREATE TABLE files(path TEXT PRIMARY KEY, hash TEXT, facts TEXT);
        INSERT INTO files VALUES
          ('unused.yml', '1', '{}'),
          ('source.py', '2', '{}'),
          ('model.sql', '3', '{}'),
          ('job.yaml', '4', '{"yaml":{"language":"ci"}}');"#,
    )?;
    let original = Manifest::read(&db)?;
    assert_eq!(
        original
            .hashes
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["job.yaml", "model.sql", "source.py"]
    );
    db.execute(
        r#"UPDATE files SET facts='{"other":true}' WHERE path='source.py'"#,
        [],
    )?;
    assert_eq!(Manifest::read(&db)?.digest, original.digest);
    db.execute(
        r#"UPDATE files SET facts='{"sql":{}}' WHERE path='model.sql'"#,
        [],
    )?;
    assert_ne!(Manifest::read(&db)?.digest, original.digest);
    Ok(())
}
