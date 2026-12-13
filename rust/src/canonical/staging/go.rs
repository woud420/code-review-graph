use anyhow::Result;
use rusqlite::Transaction;
use std::{collections::BTreeMap, path::Path};

pub(super) fn dependents(
    tx: &Transaction<'_>,
    root: &Path,
    files: &BTreeMap<String, String>,
) -> Result<()> {
    // Package siblings do not import each other. Even an unresolved call can gain a target.
    let changes = tx
        .prepare(
            "SELECT file, NOT EXISTS(SELECT 1 FROM nodes WHERE file_path=file)
            FROM original_changes WHERE file GLOB '*.go'",
        )?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let folders = changes
        .iter()
        .filter_map(|(f, _)| Path::new(f).parent())
        .collect::<std::collections::HashSet<_>>();
    if folders.is_empty() {
        return Ok(());
    }
    // An imported package points at its directory, not any individual source.
    let mut importers = tx.prepare(
        "INSERT OR IGNORE INTO affected
        SELECT file_path FROM edges WHERE target_qualified=?1 AND kind='IMPORTS_FROM'
        AND json_extract(extra,'$.import_scope')='package'",
    )?;
    for folder in &folders {
        importers.execute([folder.to_string_lossy()])?;
    }
    // Import edges are bare module paths while the package is absent.
    if changes.iter().any(|(_, added)| *added) {
        let mut unresolved = tx.prepare(
            "SELECT file_path,target_qualified FROM edges WHERE kind='IMPORTS_FROM'
             AND file_path GLOB '*.go' AND target_qualified NOT GLOB '/*'",
        )?;
        let mut restore = tx.prepare("INSERT OR IGNORE INTO affected VALUES(?)")?;
        let mut rows = unresolved.query([])?;
        while let Some(row) = rows.next()? {
            let file: String = row.get(0)?;
            let import: String = row.get(1)?;
            if crate::parser::go::local_dir(root, &file, &import, |dir| {
                folders.contains(root.join(dir).as_path())
            })
            .is_some()
            {
                restore.execute([file])?;
            }
        }
    }
    let mut add = tx.prepare(
        "INSERT OR IGNORE INTO affected SELECT ?1 WHERE EXISTS(
        SELECT 1 FROM edges WHERE file_path=?1 AND kind='CALLS')",
    )?;
    for file in files.keys().filter(|file| file.ends_with(".go")) {
        let path = root.join(file);
        if path.parent().is_some_and(|parent| folders.contains(parent)) {
            add.execute([path.to_string_lossy()])?;
        }
    }
    Ok(())
}
