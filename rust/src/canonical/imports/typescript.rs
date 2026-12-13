use super::import_target;
use crate::canonical::{Writer, import_edge, qualified};
use crate::model::{
    Export, ParsedFile,
    typescript::{ImportForm, ModuleImport},
};
use anyhow::Result;
use rusqlite::{Transaction, params};
use std::collections::{BTreeMap, HashSet};

const MAX_DEPENDENT_FILES: usize = 500;

pub(in crate::canonical) fn script(language: &str) -> bool {
    matches!(language, "javascript" | "typescript" | "tsx" | "vue")
}

pub(in crate::canonical) fn constructor_sites(facts: &ParsedFile) -> HashSet<(&str, &str, usize)> {
    facts
        .typescript
        .constructor_modules
        .keys()
        .filter_map(|&index| facts.calls.get(index))
        .map(|call| (call.caller.as_str(), call.callee.as_str(), call.line))
        .collect()
}

pub(in crate::canonical) fn dependents(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch("CREATE TEMP TABLE script_changes(file TEXT PRIMARY KEY)")?;
    let mut roots = tx.prepare(
        "SELECT c.file,n.language FROM original_changes c JOIN nodes n ON n.qualified_name=c.file WHERE n.kind='File'",
    )?;
    let mut roots = roots.query([])?;
    let mut dependencies = tx.prepare(
        "SELECT file_path FROM edges INDEXED BY idx_edges_target_kind
         WHERE target_qualified=?1 AND kind='IMPORTS_FROM'
         UNION SELECT e.file_path FROM nodes n
         JOIN edges e INDEXED BY idx_edges_target_kind ON e.target_qualified=n.qualified_name
         WHERE n.file_path=?1 AND e.kind IN ('CALLS','IMPORTS_FROM','INHERITS','IMPLEMENTS')",
    )?;
    let mut add = tx.prepare("INSERT OR IGNORE INTO affected VALUES(?)")?;
    let hops = std::env::var("CRG_DEPENDENT_HOPS")
        .ok()
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .unwrap_or(2);
    while let Some(row) = roots.next()? {
        if !script(&row.get::<_, String>(1)?) {
            continue;
        }
        let changed: String = row.get(0)?;
        tx.execute("INSERT INTO script_changes VALUES(?)", [&changed])?;
        let mut seen = HashSet::from([changed.clone()]);
        let mut frontier = vec![changed.clone()];
        for _ in 0..hops {
            let mut next = Vec::new();
            for file in frontier {
                for child in dependencies.query_map([file], |r| r.get::<_, String>(0))? {
                    let child = child?;
                    if seen.insert(child.clone()) {
                        next.push(child);
                    }
                }
            }
            if seen.len() - 1 > MAX_DEPENDENT_FILES {
                eprintln!(
                    "WARNING: Dependent expansion capped at {} files for {changed}",
                    seen.len() - 1
                );
                break;
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        seen.remove(&changed);
        for file in seen.iter().take(MAX_DEPENDENT_FILES) {
            add.execute([file])?;
        }
    }
    Ok(())
}

impl Writer<'_> {
    // Re-exports have no public import edge. Compare the actual bindings from
    // the staged resolver with the last successfully committed public graph.
    pub(in crate::canonical) fn rebind_constructors(
        &self,
        tx: &Transaction<'_>,
        full: bool,
    ) -> Result<()> {
        use crate::canonical::{metadata, set_metadata};
        use crate::model::typescript::CONSTRUCTOR_BINDINGS;

        let current = metadata(self.staging, CONSTRUCTOR_BINDINGS)?.unwrap_or_default();
        let previous = metadata(tx, CONSTRUCTOR_BINDINGS)?.unwrap_or_default();
        if current == previous {
            return Ok(());
        }
        if !full && !current.is_empty() {
            let prior: BTreeMap<String, String> = if previous.is_empty() {
                BTreeMap::new()
            } else {
                serde_json::from_str(&previous)?
            };
            let mut add = tx.prepare("INSERT OR IGNORE INTO affected VALUES(?)")?;
            for (file, fingerprint) in serde_json::from_str::<BTreeMap<String, String>>(&current)? {
                if prior.get(&file) != Some(&fingerprint) {
                    add.execute([self.root.join(file).to_string_lossy()])?;
                }
            }
        }
        set_metadata(tx, CONSTRUCTOR_BINDINGS, &current)
    }

    fn script_module(&self, file: &str, specifier: &str) -> Option<String> {
        import_target(file, specifier, "typescript", self.paths).or_else(|| {
            self.ts_paths
                .resolve(file, specifier, |p| self.paths.contains(p))
        })
    }

    pub(in crate::canonical) fn write_script_imports(
        &self,
        tx: &Transaction<'_>,
        relative: &str,
        path: &str,
        imports: &[ModuleImport],
    ) -> Result<()> {
        if imports.is_empty() {
            return Ok(());
        }
        let mut rows: Vec<(String, usize, Option<&str>)> = Vec::new();
        let mut first = BTreeMap::<String, usize>::new();
        for site in imports {
            let target = self
                .script_module(relative, &site.module)
                .map(|file| self.root.join(file).to_string_lossy().into_owned())
                .unwrap_or_else(|| site.module.clone());
            let context = match site.form {
                ImportForm::TypeOnly => Some("type_only"),
                ImportForm::InlineTypes if !self.ts_paths.keeps_empty_imports(relative) => {
                    Some("type_only")
                }
                ImportForm::Deferred => Some("deferred"),
                _ => None,
            };
            // Module calls upgrade the first edge to the strongest load and cite its line.
            // Separate import statements still contribute independently to build counts.
            if matches!(site.form, ImportForm::Require | ImportForm::Deferred)
                && let Some(&index) = first.get(&target)
            {
                let (_, line, old) = &mut rows[index];
                if old.is_some() && (context.is_none() || *old == Some("type_only")) {
                    *old = context;
                    *line = site.line;
                }
                continue;
            }
            first.entry(target.clone()).or_insert(rows.len());
            rows.push((target, site.line, context));
        }
        for (target, line, context) in rows {
            let extra = match context {
                Some(value) => serde_json::json!({"import_context":value}),
                None => serde_json::json!({}),
            };
            import_edge(tx, path, &target, line, &extra, 1)?;
        }
        Ok(())
    }

    pub(in crate::canonical) fn script_import_targets(
        &self,
        file: &str,
        facts: &ParsedFile,
    ) -> Result<BTreeMap<String, (String, String)>> {
        let mut targets = BTreeMap::new();
        let mut names: HashSet<_> = facts
            .calls
            .iter()
            .map(|call| call.callee.as_str())
            .chain(
                facts
                    .typescript
                    .references
                    .iter()
                    .map(|(_, name, _)| name.as_str()),
            )
            .collect();
        for binding in facts.imports.iter().rev() {
            if !names.remove(binding.local.as_str()) {
                continue;
            }
            let Some(origin) = self.script_module(file, &binding.module) else {
                continue;
            };
            let name = match binding.imported.as_str() {
                "*" | "default" => binding.local.as_str(),
                named => named,
            };
            let (file, name) = self
                .script_export(&origin, name, &mut HashSet::new())?
                .unwrap_or_else(|| (origin, name.to_owned()));
            let target = qualified(&self.root.join(file).to_string_lossy(), &name);
            targets.insert(binding.local.clone(), (name, target));
        }
        Ok(targets)
    }

    fn script_export(
        &self,
        file: &str,
        name: &str,
        seen: &mut HashSet<(String, String)>,
    ) -> Result<Option<(String, String)>> {
        if !seen.insert((file.to_owned(), name.to_owned())) {
            return Ok(None);
        }
        if self
            .staging
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM symbols WHERE file=? AND name=?)")?
            .query_row(params![file, name], |row| row.get::<_, bool>(0))?
        {
            return Ok(Some((file.to_owned(), name.to_owned())));
        }
        let (exports, named_default) = self
            .staging
            .prepare_cached("SELECT json_extract(facts,'$.exports'),coalesce(json_extract(facts,'$.typescript.named_default_export'),0) FROM files WHERE path=?")?
            .query_row([file], |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)))?;
        for export in serde_json::from_str::<Vec<Export>>(&exports)? {
            // Only a named export clause redirects an upstream lookup for the name "default".
            if export.name == name && (name != "default" || named_default) {
                let origin = export
                    .module
                    .as_deref()
                    .and_then(|m| self.script_module(file, m));
                if let Some(origin) = origin {
                    let target = self
                        .script_export(&origin, &export.local, seen)?
                        .unwrap_or((origin, export.local));
                    return Ok(Some(target));
                }
                return Ok(Some((file.to_owned(), export.local)));
            }
            if export.name == "*"
                && let Some(origin) = export
                    .module
                    .as_deref()
                    .and_then(|m| self.script_module(file, m))
                && let Some(target) = self.script_export(&origin, name, seen)?
            {
                return Ok(Some(target));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use crate::canonical::{index, postprocess::Level};
    use anyhow::Result;
    use rusqlite::Connection;
    use std::fs;

    #[test]
    fn imported_calls_and_values_follow_named_export_clauses() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let db = root.join(".code-review-graph/graph.db");
        for (file, source) in [
            ("src.ts", "export default function action() {}"),
            (
                "clause.ts",
                "function action() {}\nexport {action as default};",
            ),
            (
                "lib.ts",
                "export {default as synthetic} from './src';\nexport {default as named} from './clause';",
            ),
            (
                "use.ts",
                "import {synthetic, named} from './lib';\nexport function invoke() { named(); synthetic(); return [named, synthetic]; }",
            ),
        ] {
            fs::write(root.join(file), source)?;
        }
        index(&root, &db, true, Level::None, false)?;
        let graph = Connection::open(&db)?;
        let expected = [
            (
                "default".to_owned(),
                Some(format!("{}::default", root.join("src.ts").display())),
            ),
            (
                format!("{}::action", root.join("clause.ts").display()),
                None,
            ),
        ];
        for kind in ["CALLS", "REFERENCES"] {
            let mut query = graph.prepare("SELECT target_qualified,json_extract(extra,'$.claimed_endpoint') FROM edges WHERE kind=? AND file_path=? ORDER BY id")?;
            let rows = query
                .query_map((kind, root.join("use.ts").to_str()), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })?
                .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()?;
            assert_eq!(rows, expected.clone().into());
        }
        Ok(())
    }
}
