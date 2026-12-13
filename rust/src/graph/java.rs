use super::Resolver;
use crate::model::syntax::Site;
use crate::parser::java::Previous;
use rusqlite::Connection;
use std::path::Path;

pub(super) fn previous_methods(db: &Connection, path: &Path) -> rusqlite::Result<Vec<Previous>> {
    let mut statement = db.prepare_cached(
        "SELECT substr(qualified_name, length(file_path) + 3), line_start, kind, params, modifiers
         FROM nodes WHERE file_path=? AND language='java' AND kind IN ('Function','Test')
         ORDER BY line_start, id",
    )?;
    statement
        .query_map([path.to_string_lossy()], |row| {
            Ok(Previous {
                id: row.get(0)?,
                line: row.get::<_, u32>(1)? as usize,
                kind: row.get(2)?,
                params: row.get(3)?,
                modifiers: row.get(4)?,
            })
        })?
        .collect()
}

pub(super) fn cached_methods(db: &Connection, path: &str) -> anyhow::Result<Vec<Previous>> {
    let raw: String = db.query_row("SELECT facts FROM files WHERE path=?", [path], |r| r.get(0))?;
    let file: crate::model::ParsedFile = serde_json::from_str(&raw)?;
    Ok(file
        .symbols
        .iter()
        .filter(|s| matches!(s.kind.as_str(), "Function" | "Test"))
        .filter_map(|s| {
            Some(Previous::from_symbol(
                s,
                file.syntax.declarations.get(&s.name)?,
            ))
        })
        .collect())
}

impl Resolver {
    pub(super) fn java_constructor(&self, file: &str, site: &Site) -> Option<(String, String)> {
        let name = &site.raw;
        if site.target.is_some()
            || site.extra.get("receiver").is_some()
            || !name.starts_with(char::is_uppercase)
            || !name.chars().all(|c| c == '_' || c.is_alphanumeric())
            || self.modules[file].facts.syntax.edges.iter().any(|e| {
                e.kind == "IMPORTS_FROM" && e.target.rsplit('.').next() == Some(name.as_str())
            })
        {
            return None;
        }
        let directory = Path::new(file).parent()?;
        let filename = format!("{name}.java");
        let adjacent = directory.join(&filename);
        if let Some(path) = adjacent.to_str().filter(|s| self.modules.contains_key(*s)) {
            return Some((path.to_owned(), name.clone()));
        }
        let root = directory.ancestors().find(|p| {
            p.file_name().is_some_and(|n| n == "java")
                && p.parent()
                    .and_then(Path::parent)
                    .and_then(Path::file_name)
                    .is_some_and(|s| s == "src")
        })?;
        let current = root.parent()?;
        if current.file_name()?.to_str()? == "main" {
            return None;
        }
        let under = current.parent()?;
        let target = directory.strip_prefix(root).ok()?.join(filename);
        self.modules
            .keys()
            .filter_map(|p| {
                let path = Path::new(p).strip_prefix(under).ok()?;
                let mut parts = path.components();
                let set = parts.next()?.as_os_str();
                if parts.next()?.as_os_str() == "java" && parts.as_path() == target {
                    Some(((set != "main", set), p))
                } else {
                    None
                }
            })
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, p)| (p.clone(), name.clone()))
    }
}
