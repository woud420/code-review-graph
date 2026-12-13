mod snapshots;
use super::{
    Writer, begin_edges, embeddings, evidence, file_hashes, hcl, imports::typescript, postprocess,
    replace_edges,
};
use crate::git::Vcs;
use crate::model::ParsedFile;
use anyhow::{Context, Result};
use rusqlite::{Connection, Transaction};
use sha2::{Digest, Sha256};
use snapshots::{read_facts, read_source};
use std::{collections::BTreeMap, path::Path};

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

// Python indexes may have matching file hashes but lack these relationships.
fn refresh_on_adoption(staging: &Connection, relative: &str, data: &[u8]) -> Result<bool> {
    if relative.ends_with(".java") {
        if String::from_utf8_lossy(data).contains("record") {
            return Ok(true);
        }
        return Ok(staging
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM symbols WHERE file=? AND name GLOB '*:S*')",
            )?
            .query_row([relative], |row| row.get(0))?);
    }
    let mut query = staging.prepare_cached(
        "SELECT json_type(facts,'$.typescript.constructor_modules') IS NOT NULL
             OR json_type(facts,'$.syntax.rust_locals') IS NOT NULL
             OR (json_type(facts,'$.go.package') IS NOT NULL AND json_array_length(facts,'$.calls')>0)
         FROM files WHERE path=?",
    )?;
    Ok(query.query_row([relative], |r| r.get(0))?)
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
        let adopting = !full && super::metadata(tx, "rust_index_version")?.is_none();
        let mut digests = BTreeMap::new();
        for (relative, hash) in &self.hashes {
            let absolute = root.join(relative);
            let path = absolute.to_str().context("non UTF-8 repository path")?;
            let data = read_source(&absolute, relative, hash)?;
            let sha = hex::encode(Sha256::digest(&data));
            let previous = old.remove(path);
            let unchanged = previous.as_ref() == Some(&sha);
            let dbt_changed = !full
                && unchanged
                && is_sql(&absolute)
                && model_changed(tx, path, &read_facts(staging, relative)?)?;
            if !unchanged
                || full
                || dbt_changed
                || (adopting && refresh_on_adoption(staging, relative, &data)?)
            {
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
        let paths = self.hashes.keys().cloned().collect();
        let writer = Writer::new(root, staging, &paths)?;
        writer.rebind_constructors(tx, full)?;
        if !full {
            expand_dependents(tx)?;
            go_dependents(tx, root, &self.hashes)?;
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
            if full && Vcs::detect(root) == Vcs::None {
                crate::graph::discovery::order_unversioned(root, &mut affected)?;
            }
            // Deletions count as updates but cannot occupy a parser worker.
            result.parsed = if full { self.len() } else { affected.len() };
            if !old.is_empty() {
                affected.retain(|path| !old.contains_key(path));
            }
            result.hcl = writer.materialize_affected(tx, &affected, &digests, full)?;
            if !full {
                postprocess::flow_changes::remap(tx)?;
            }
            for path in old.keys() {
                tx.execute("DELETE FROM edges WHERE kind='IMPORTS_FROM' AND target_qualified=? AND json_extract(extra,'$.robot_setting')='resource'", [path])?;
            }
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
        let returns = if affected
            .iter()
            .any(|p| crate::parser::has_extension(p, "py"))
        {
            evidence::ReturnIndex::read(self.staging)?
        } else {
            evidence::ReturnIndex::default()
        };
        snapshots::visit(
            self.staging,
            self.root,
            affected,
            digests,
            |relative, facts, source, sha| {
                self.materialize_file(tx, relative, facts, source, sha, &returns)
            },
        )?;
        replace_edges(tx)?;
        self.hcl.rebind(tx, full)
    }
}

fn go_dependents(
    tx: &Transaction<'_>,
    root: &Path,
    files: &BTreeMap<String, String>,
) -> Result<()> {
    // Package siblings do not import each other. Even an unresolved call can gain a target.
    let changes = tx
        .prepare("SELECT file FROM original_changes WHERE file GLOB '*.go'")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let folders = changes
        .iter()
        .filter_map(|f| Path::new(f).parent())
        .collect::<std::collections::HashSet<_>>();
    if folders.is_empty() {
        return Ok(());
    }
    let mut add = tx.prepare("INSERT OR IGNORE INTO affected SELECT ?1 WHERE EXISTS(
        SELECT 1 FROM edges WHERE file_path=?1 AND kind='CALLS' AND json_type(extra,'$.receiver') IS NULL)")?;
    for file in files.keys().filter(|file| file.ends_with(".go")) {
        let path = root.join(file);
        if path.parent().is_some_and(|parent| folders.contains(parent)) {
            add.execute([path.to_string_lossy()])?;
        }
    }
    Ok(())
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
