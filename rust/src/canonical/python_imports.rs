use anyhow::Result;
use rusqlite::{Transaction, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Default, Debug, Serialize)]
pub struct Counts {
    files_indexed: usize,
    pub imports_updated: usize,
    imports_resolved: usize,
    imports_ambiguous: usize,
}

fn module_suffixes(files: &BTreeSet<String>) -> BTreeMap<String, Vec<&str>> {
    let stdlib: BTreeSet<_> = include_str!("imports/stdlib-modules.txt")
        .split_whitespace()
        .collect();
    let mut suffixes = BTreeMap::<String, Vec<&str>>::new();
    for file in files {
        let path = Path::new(file);
        if path.extension().is_none_or(|ext| ext != "py") {
            continue;
        }
        let stem = if path.ends_with("__init__.py") {
            path.parent().unwrap().to_owned()
        } else {
            path.with_extension("")
        };
        for parent in stem.ancestors().skip(1) {
            let module = stem
                .strip_prefix(parent)
                .unwrap()
                .iter()
                .map(|part| part.to_string_lossy())
                .collect::<Vec<_>>()
                .join(".");
            if stdlib.contains(module.split('.').next().unwrap())
                && files.contains(parent.join("__init__.py").to_string_lossy().as_ref())
            {
                continue;
            }
            suffixes.entry(module).or_default().push(file);
        }
    }
    suffixes
}

pub(super) fn resolve(tx: &Transaction<'_>) -> Result<Counts> {
    let files = tx
        .prepare("SELECT file_path FROM nodes WHERE kind='File' AND language='python'")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<BTreeSet<String>>>()?;
    let mut counts = Counts {
        files_indexed: files.len(),
        ..Counts::default()
    };
    if files.is_empty() {
        return Ok(counts);
    }
    let suffixes = module_suffixes(&files);
    let mut select = tx.prepare(
        "SELECT e.id,e.target_qualified,e.extra FROM edges e JOIN nodes n ON n.qualified_name=e.file_path
         WHERE n.kind='File' AND n.language='python' AND e.kind='IMPORTS_FROM'"
    )?;
    let mut rows = select.query([])?;
    let mut updates = Vec::new();
    while let Some(row) = rows.next()? {
        let current: String = row.get(1)?;
        let extra: Option<String> = row.get(2)?;
        let extra: Value = extra
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        let raw = match extra["python_module"].as_str() {
            Some(raw) => raw,
            None if files.contains(&current)
                || current.starts_with('.')
                || current.contains(['/', '\\']) =>
            {
                continue;
            }
            None => &current,
        };
        let candidates = suffixes.get(raw).map_or(&[][..], Vec::as_slice);
        let mut desired = extra.clone();
        desired["python_module"] = raw.into();
        let target = if let [unique] = candidates {
            desired["import_resolution"] = "repository_suffix".into();
            for key in [
                "import_candidates",
                "import_candidate_count",
                "import_candidates_truncated",
            ] {
                desired.as_object_mut().unwrap().remove(key);
            }
            *unique
        } else {
            desired["import_resolution"] = if candidates.is_empty() {
                "unresolved"
            } else {
                "ambiguous"
            }
            .into();
            desired["import_candidates"] = json!(&candidates[..candidates.len().min(20)]);
            desired["import_candidate_count"] = candidates.len().into();
            desired["import_candidates_truncated"] = (candidates.len() > 20).into();
            raw
        };
        if target == current && desired == extra {
            continue;
        }
        updates.push((
            target.to_owned(),
            desired.to_string(),
            row.get::<_, i64>(0)?,
        ));
        counts.imports_resolved += usize::from(candidates.len() == 1);
        counts.imports_ambiguous += usize::from(candidates.len() > 1);
    }
    let mut update = tx.prepare("UPDATE edges SET target_qualified=?,extra=? WHERE id=?")?;
    for (target, extra, id) in updates {
        counts.imports_updated += update.execute(params![target, extra, id])?;
    }
    Ok(counts)
}
