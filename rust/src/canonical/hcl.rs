use super::{NodeRow, edge, qualified, write_node};
use crate::model::{ParsedFile, hcl::HclFacts};
use anyhow::Result;
use rusqlite::{Transaction, params};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

fn module_source(file: &Path, source: &str) -> Option<PathBuf> {
    if !(source.starts_with("./") || source.starts_with("../")) {
        return None;
    }
    let path = file.parent()?.join(source);
    if let Ok(path) = path.canonicalize() {
        return Some(path);
    }
    let mut parts = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                parts.pop();
            }
            Component::CurDir => {}
            part => parts.push(part),
        }
    }
    Some(parts)
}

#[derive(Default, Debug, serde::Serialize)]
pub struct Counts {
    pub references_resolved: i64,
    pub imports_resolved: i64,
}

#[derive(Default)]
pub(super) struct Modules {
    files: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    names: BTreeMap<PathBuf, BTreeMap<String, BTreeSet<PathBuf>>>,
}

impl Modules {
    pub(super) fn load(root: &Path, staging: &rusqlite::Connection) -> Result<Self> {
        let mut modules = Self::default();
        let mut query = staging
            .prepare("SELECT path, facts FROM files WHERE path GLOB '*.tf' OR path GLOB '*.hcl'")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let relative: String = row.get(0)?;
            let json: String = row.get(1)?;
            let file = root.join(relative);
            let dir = file.parent().unwrap().to_owned();
            modules
                .files
                .entry(dir.clone())
                .or_default()
                .insert(file.clone());
            let facts: ParsedFile = serde_json::from_str(&json)?;
            let ns = modules.names.entry(dir).or_default();
            for name in facts.hcl.types.keys() {
                ns.entry(name.clone()).or_default().insert(file.clone());
            }
        }
        Ok(modules)
    }

    pub(super) fn rebind(&self, tx: &Transaction<'_>, full: bool) -> Result<Counts> {
        let mut counts = tx.query_row(
            "SELECT count(*) FILTER (WHERE kind='REFERENCES'),
                    count(*) FILTER (WHERE kind='IMPORTS_FROM') FROM imported WHERE hcl_rebound",
            [],
            |r| {
                Ok(Counts {
                    references_resolved: r.get(0)?,
                    imports_resolved: r.get(1)?,
                })
            },
        )?;
        if full
            || self.files.is_empty()
            || !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM affected WHERE file GLOB '*.tf' OR file GLOB '*.hcl')",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok(counts);
        }
        // An unchanged Terraform file can acquire a target without being reparsed.
        // A previously bound reference or import keeps its target while it exists.
        let mut pending = tx.prepare(
            "SELECT e.id,e.kind,e.file_path,e.target_qualified,json_extract(e.extra,'$.claimed_endpoint')
             FROM edges e JOIN nodes f ON f.qualified_name=e.file_path
             WHERE f.kind='File' AND f.language='hcl' AND e.file_path NOT IN (SELECT file FROM affected)
               AND ((e.kind='REFERENCES' AND NOT EXISTS (SELECT 1 FROM nodes n WHERE n.qualified_name=e.target_qualified))
                 OR (e.kind='IMPORTS_FROM' AND (e.target_qualified GLOB './*' OR e.target_qualified GLOB '../*')))"
        )?;
        let rows = pending
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, kind, file, target, claim) in rows {
            if kind == "IMPORTS_FROM" {
                let resolved = self.import(Path::new(&file), &target);
                if resolved != target {
                    tx.execute(
                        "UPDATE edges SET target_qualified=? WHERE id=?",
                        params![resolved, id],
                    )?;
                    counts.imports_resolved += 1;
                }
                continue;
            }
            let claimed = claim.as_deref().unwrap_or(&target);
            let name = claimed.split_once("::").map_or(claimed, |(_, name)| name);
            if let Some(found) = self.resolve(Path::new(&file), name) {
                tx.execute("UPDATE edges SET target_qualified=?,extra=json_remove(extra,'$.claimed_endpoint') WHERE id=?",
                    params![qualified(&found.to_string_lossy(), name), id])?;
                counts.references_resolved += 1;
            } else if target.contains("::") {
                tx.execute("UPDATE edges SET target_qualified=?,extra=json_set(extra,'$.claimed_endpoint',target_qualified) WHERE id=?",
                    params![name.rsplit('.').next().unwrap_or(name), id])?;
            }
        }
        Ok(counts)
    }

    fn resolve<'a>(&'a self, file: &Path, name: &str) -> Option<&'a PathBuf> {
        let options = self.names.get(file.parent()?)?.get(name)?;
        options
            .get(file)
            .or_else(|| (options.len() == 1).then(|| options.first()).flatten())
    }

    fn import(&self, file: &Path, raw: &str) -> String {
        let Some(local) = module_source(file, raw) else {
            return raw.into();
        };
        if let Some(files) = self.files.get(&local) {
            let target = files.get(&local.join("main.tf")).or_else(|| files.first());
            if let Some(target) = target {
                return target.to_string_lossy().into_owned();
            }
        }
        if local
            .parent()
            .and_then(|dir| self.files.get(dir))
            .is_some_and(|e| e.contains(&local))
        {
            return local.to_string_lossy().into_owned();
        }
        raw.into()
    }

    pub(super) fn edges(&self, tx: &Transaction<'_>, path: &str, facts: &HclFacts) -> Result<()> {
        let file = Path::new(path);
        for (raw, line) in &facts.modules {
            let target = self.import(file, raw);
            tx.prepare_cached("INSERT INTO imported(kind,source,target,path,line,hcl_rebound) VALUES('IMPORTS_FROM',?1,?2,?1,?3,?4) ON CONFLICT DO UPDATE SET occurrences=occurrences+1")?.execute(params![path,target,*line as i64,target!=*raw])?;
        }
        let mut save=tx.prepare_cached("INSERT INTO imported(kind,source,target,path,line,resolution,extra,hcl_rebound) VALUES('REFERENCES',?,?,?,?,?,?,?) ON CONFLICT DO UPDATE SET occurrences=occurrences+1")?;
        for (owner, name, line) in &facts.references {
            let (target, resolution, extra) = if let Some(found) = self.resolve(file, name) {
                (
                    qualified(&found.to_string_lossy(), name),
                    "direct",
                    json!({}),
                )
            } else {
                (
                    name.rsplit('.').next().unwrap_or(name).to_owned(),
                    "unresolved",
                    json!({"claimed_endpoint":qualified(path,name)}),
                )
            };
            save.execute(params![
                qualified(path, owner),
                target,
                path,
                *line as i64,
                resolution,
                extra.to_string(),
                resolution == "direct" && target != qualified(path, name)
            ])?;
        }
        Ok(())
    }
}

pub(super) fn declarations(
    tx: &Transaction<'_>,
    path: &str,
    sha: &str,
    lines: usize,
    test_file: bool,
    file: &ParsedFile,
) -> Result<()> {
    write_node(
        tx,
        path,
        "hcl",
        sha,
        NodeRow {
            literal_symbol: None,
            test_file,
            name: path,
            qualified: path,
            kind: "File",
            parent: None,
            start: 1,
            end: lines,
            declaration: None,
            extra: None,
        },
    )?;
    for s in &file.symbols {
        let name = &s.name;
        let qn = qualified(path, name);
        write_node(
            tx,
            path,
            "hcl",
            sha,
            NodeRow {
                literal_symbol: None,
                test_file,
                name,
                qualified: &qn,
                kind: &s.kind,
                parent: None,
                start: s.start_line,
                end: s.end_line,
                declaration: None,
                extra: Some(&json!({"hcl_type":file.hcl.types[name]})),
            },
        )?;
        edge(tx, "CONTAINS", path, &qn, path, s.start_line, None)?;
    }
    Ok(())
}
