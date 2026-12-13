use super::{NodeRow, import_edge, qualified, write_node};
use crate::model::ParsedFile;
use anyhow::Result;
use rusqlite::{Transaction, params};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(super) fn materialize(
    tx: &Transaction<'_>,
    path: &str,
    sha: &str,
    lines: usize,
    test_file: bool,
    facts: &ParsedFile,
) -> Result<()> {
    let yaml = &facts.yaml;
    if yaml.language.is_empty() {
        return Ok(());
    }
    write_node(
        tx,
        path,
        &yaml.language,
        sha,
        NodeRow {
            test_file,
            name: path,
            qualified: path,
            literal_symbol: None,
            kind: "File",
            parent: None,
            start: 1,
            end: lines,
            declaration: None,
            extra: Some(&yaml.file),
        },
    )?;
    for symbol in &facts.symbols {
        let d = &yaml.declarations[&symbol.name];
        write_node(
            tx,
            path,
            &yaml.language,
            sha,
            NodeRow {
                test_file,
                name: &d.name,
                qualified: &qualified(path, &symbol.name),
                literal_symbol: None,
                kind: &symbol.kind,
                parent: d.parent.as_deref(),
                start: symbol.start_line,
                end: symbol.end_line,
                declaration: None,
                extra: Some(&d.extra),
            },
        )?;
    }
    let mut save=tx.prepare_cached("INSERT INTO imported(kind,source,target,path,line,resolution,extra) VALUES(?,?,?,?,?,?,?) ON CONFLICT DO UPDATE SET occurrences=occurrences+1")?;
    for e in &yaml.edges {
        let source = qualified(path, &e.source);
        let target = if e.local {
            qualified(path, &e.target)
        } else {
            e.target.clone()
        };
        let resolution = if e.kind == "CALLS" {
            Some(if e.local { "direct" } else { "unresolved" })
        } else {
            None
        };
        save.execute(params![
            e.kind,
            source,
            target,
            path,
            e.line as i64,
            resolution,
            e.extra.to_string()
        ])?;
    }
    Ok(())
}

fn defaults(template: &Path, files: &HashSet<PathBuf>) -> Option<PathBuf> {
    let owner = template
        .ancestors()
        .filter(|dir| dir.ends_with("templates"))
        .filter_map(Path::parent)
        .find(|dir| files.contains(&dir.join("Chart.yaml")))?;
    let values = owner.join("values.yaml");
    files.contains(&values).then_some(values)
}

pub(super) fn refresh_helm(tx: &Transaction<'_>) -> Result<()> {
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM affected
        WHERE file GLOB '*/Chart.yaml' OR file GLOB '*/values.yaml'
           OR file GLOB '*/templates/*.y*ml')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let files = tx
        .prepare(
            "SELECT file_path FROM nodes WHERE kind='File' AND
        (file_path GLOB '*/Chart.yaml' OR file_path GLOB '*/values.yaml')",
        )?
        .query_map([], |r| Ok(PathBuf::from(r.get::<_, String>(0)?)))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    // Metadata can change ownership without changing any template bytes.
    let mut query = tx.prepare(
        "SELECT n.file_path, json_extract(n.extra, '$.helm_values_line'), e.id, e.target_qualified
         FROM nodes n LEFT JOIN edges e ON e.source_qualified=n.qualified_name
          AND e.kind='IMPORTS_FROM' AND json_extract(e.extra, '$.helm_values')=1
         WHERE n.kind='File' AND n.file_path GLOB '*/templates/*.y*ml'
           AND (n.file_path IN affected OR EXISTS (
              SELECT 1 FROM affected WHERE file GLOB '*/Chart.yaml' OR file GLOB '*/values.yaml'))
           AND json_type(n.extra, '$.helm_values_line')='integer' ORDER BY n.file_path",
    )?;
    let mut rows = query.query([])?;
    let mut stale = Vec::new();
    while let Some(row) = rows.next()? {
        let template: String = row.get(0)?;
        let target = defaults(Path::new(&template), &files);
        if let Some(id) = row.get::<_, Option<i64>>(2)? {
            let old: String = row.get(3)?;
            if target.as_deref() == Some(Path::new(&old)) {
                continue;
            }
            stale.push(id);
        }
        if let Some(path) = target {
            import_edge(
                tx,
                &template,
                &path.to_string_lossy(),
                row.get::<_, u32>(1)? as usize,
                &serde_json::json!({"helm_values":true}),
                1,
            )?;
        }
    }
    for id in stale {
        tx.prepare_cached("DELETE FROM edges WHERE id=?")?
            .execute([id])?;
    }
    Ok(())
}
