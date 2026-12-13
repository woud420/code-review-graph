use super::{Module, Target};
use crate::model::syntax::Edge;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct Projects {
    owners: HashMap<PathBuf, Option<PathBuf>>,
    descriptors: BTreeMap<String, String>,
}

impl Projects {
    pub(super) fn observe_directory(&mut self, root: &Path, dir: &Path) -> Option<PathBuf> {
        if let Some(owner) = self.owners.get(dir) {
            return owner.clone();
        }
        let mut local = Vec::new();
        for entry in std::fs::read_dir(root.join(dir))
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = dir.join(entry.file_name());
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("csproj"))
            {
                let mut hash = blake3::Hasher::new();
                if entry.file_type().is_ok_and(|t| t.is_file())
                    && let Ok(file) = std::fs::File::open(entry.path())
                {
                    hash.update_reader(file).ok();
                }
                let relative = path
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/");
                self.descriptors
                    .insert(relative, hash.finalize().to_hex().to_string());
                if path.extension().is_some_and(|ext| ext == "csproj") {
                    local.push(path);
                }
            }
        }
        let owner = match local.as_slice() {
            [] => dir.parent().map_or_else(
                || Some(PathBuf::new()),
                |parent| self.observe_directory(root, parent),
            ),
            [project] => Some(project.clone()),
            _ => None,
        };
        self.owners.insert(dir.to_owned(), owner.clone());
        owner
    }

    fn global_using_scope<'a>(&'a self, file: &'a Path) -> &'a Path {
        // With ambiguous ownership a global using is visible only in its declaring file.
        file.parent()
            .and_then(|p| self.owners.get(p))
            .and_then(Option::as_deref)
            .unwrap_or(file)
    }

    // The staging and public databases commit independently. Each tracks the project
    // inputs it actually used so retrying a failed public write still rebinds it.
    pub(crate) fn update_snapshot(&self, db: &Connection) -> Result<Option<Vec<String>>> {
        let previous: Option<String> = db
            .query_row(
                "SELECT value FROM metadata WHERE key='rust_csharp_projects'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if self.owners.is_empty() && previous.is_none() {
            return Ok(None);
        }
        let snapshot = serde_json::to_string(&self.descriptors)?;
        if previous.as_deref() == Some(snapshot.as_str()) {
            return Ok(None);
        }
        let paths = if let Some(previous) = previous {
            let previous: BTreeMap<String, String> = serde_json::from_str(&previous)?;
            let paths: BTreeSet<_> = previous.keys().chain(self.descriptors.keys()).collect();
            paths
                .into_iter()
                .filter(|p| previous.get(*p) != self.descriptors.get(*p))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        db.execute(
            "INSERT OR REPLACE INTO metadata VALUES ('rust_csharp_projects',?)",
            [snapshot],
        )?;
        Ok(Some(paths))
    }
}

#[derive(Default)]
pub(super) struct Bindings {
    pub projects: HashMap<String, PathBuf>,
    pub methods: HashMap<String, Vec<Target>>,
    pub types: HashMap<String, Vec<Target>>,
    pub imports: HashMap<String, Vec<Edge>>,
    pub global_imports: HashMap<PathBuf, Vec<Edge>>,
}

impl Bindings {
    pub(super) fn collect(projects: &Projects, modules: &BTreeMap<String, Module>) -> Self {
        let mut index = Self::default();
        for (file, module) in modules.iter().filter(|(f, _)| f.ends_with(".cs")) {
            let project = projects.global_using_scope(Path::new(file));
            index.projects.insert(file.clone(), project.to_owned());
            for symbol in &module.facts.symbols {
                if symbol.kind == "Class" {
                    let mut key = symbol.name.clone();
                    if let Some(arity) = module
                        .facts
                        .syntax
                        .declarations
                        .get(&key)
                        .and_then(|d| d.extra["csharp_arity"].as_u64())
                        && !module.facts.syntax.custom_names.contains_key(&key)
                    {
                        key.push('`');
                        key.push_str(&arity.to_string());
                    }
                    index
                        .types
                        .entry(key)
                        .or_default()
                        .push((file.clone(), symbol.name.clone()));
                } else if matches!(symbol.kind.as_str(), "Function" | "Test") {
                    index
                        .methods
                        .entry(symbol.name.clone())
                        .or_default()
                        .push((file.clone(), symbol.name.clone()));
                }
            }
            for edge in &module.facts.syntax.edges {
                if edge.kind != "IMPORTS_FROM" {
                    continue;
                }
                if edge.extra["csharp_global"] != true {
                    index
                        .imports
                        .entry(file.clone())
                        .or_default()
                        .push(edge.clone());
                } else {
                    index
                        .global_imports
                        .entry(project.to_owned())
                        .or_default()
                        .push(edge.clone());
                }
            }
        }
        index
    }
}
