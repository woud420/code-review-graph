use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

const CONFIG_NAMES: [&str; 3] = ["tsconfig.json", "tsconfig.app.json", "jsconfig.json"];
const EXTENSIONS: [&str; 7] = ["ts", "tsx", "js", "jsx", "vue", "mts", "cts"];

#[derive(Default)]
struct Options {
    base_url: Option<PathBuf>,
    paths_dir: PathBuf,
    paths: Vec<(String, Vec<String>)>,
    verbatim: bool,
    preserve: bool,
}

// Resolve .. at the path as written. A symlinked config inherits from the link's directory.
fn relative(path: &Path) -> Option<PathBuf> {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if result.pop() => {}
            Component::Normal(name) => result.push(name),
            _ => return None,
        }
    }
    Some(result)
}

fn read_config(root: &Path, file: &Path) -> Option<Value> {
    let path = root.join(file).canonicalize().ok()?;
    if !path.starts_with(root) || !path.is_file() {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    crate::config::parse_jsonc(&String::from_utf8_lossy(&bytes))
}

impl Options {
    fn load(root: &Path, entry: &Path) -> Self {
        let mut seen = BTreeSet::new();
        let mut chain = Vec::new();
        let mut file = entry.to_owned();
        while seen.insert(file.clone()) {
            let Some(data) = read_config(root, &file) else {
                break;
            };
            let dir = file.parent().unwrap_or(Path::new(""));
            let parent = data["extends"]
                .as_str()
                .filter(|s| s.starts_with('.'))
                .and_then(|s| relative(&dir.join(s)));
            chain.push((dir.to_owned(), data));
            let Some(parent) = parent else { break };
            file = parent;
            if !file.to_string_lossy().ends_with(".json") && !root.join(&file).is_file() {
                file.add_extension("json");
            }
        }
        let mut options = Self::default();
        for (dir, data) in chain.into_iter().rev() {
            options.overlay(&dir, &data["compilerOptions"]);
        }
        options.paths.sort_by_key(|(key, _)| {
            std::cmp::Reverse(key.split('*').next().unwrap_or_default().chars().count())
        });
        options
    }

    fn overlay(&mut self, dir: &Path, options: &Value) {
        if let Some(url) = options.get("baseUrl") {
            self.base_url = url.as_str().map(|s| dir.join(s));
        }
        if let Some(paths) = options.get("paths") {
            self.paths_dir = dir.to_owned();
            self.paths = paths
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(key, values)| {
                    let targets = values
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect();
                    Some((key.clone(), targets))
                })
                .collect();
        }
        if let Some(value) = options.get("verbatimModuleSyntax") {
            self.verbatim = value == true;
        }
        if let Some(value) = options.get("importsNotUsedAsValues") {
            self.preserve = matches!(value.as_str(), Some("preserve" | "error"));
        }
    }
}

pub(crate) struct TsPaths(BTreeMap<PathBuf, Options>);

impl TsPaths {
    pub(crate) fn load<'a>(root: &Path, files: impl Iterator<Item = &'a String>) -> Self {
        let mut selected = BTreeMap::new();
        for file in files {
            let path = Path::new(file);
            let Some(name) = path.file_name() else {
                continue;
            };
            let Some(rank) = CONFIG_NAMES.iter().position(|s| name == *s) else {
                continue;
            };
            let dir = path.parent().unwrap_or(Path::new(""));
            let chosen = selected.entry(dir).or_insert(rank);
            *chosen = rank.min(*chosen);
        }
        if selected.is_empty() {
            return Self(BTreeMap::new());
        }
        let root = root.canonicalize().unwrap_or_else(|_| root.to_owned());
        Self(
            selected
                .into_iter()
                .map(|(dir, rank)| {
                    (
                        dir.to_owned(),
                        Options::load(&root, &dir.join(CONFIG_NAMES[rank])),
                    )
                })
                .collect(),
        )
    }

    fn nearest(&self, from: &str) -> Option<&Options> {
        Path::new(from)
            .parent()?
            .ancestors()
            .find_map(|dir| self.0.get(dir))
    }

    pub(crate) fn keeps_empty_imports(&self, from: &str) -> bool {
        self.nearest(from)
            .is_some_and(|options| options.verbatim || options.preserve)
    }

    pub(crate) fn resolve(
        &self,
        from: &str,
        spec: &str,
        exists: impl Fn(&str) -> bool,
    ) -> Option<String> {
        if spec.starts_with('.') || Path::new(spec).is_absolute() {
            return None;
        }
        let config = self.nearest(from)?;
        let anchor = config.base_url.as_ref().unwrap_or(&config.paths_dir);
        let mut matched = false;
        for (pattern, targets) in &config.paths {
            let suffix = match pattern.split_once('*') {
                Some((start, end)) => spec.strip_prefix(start).and_then(|s| s.strip_suffix(end)),
                None => (spec == pattern).then_some(""),
            };
            let Some(suffix) = suffix else { continue };
            matched = true;
            for target in targets {
                let mapped = target.replacen('*', suffix, 1);
                if let Some(file) = probe(&anchor.join(mapped), &exists) {
                    return Some(file);
                }
            }
        }
        // A matching alias suppresses the baseUrl fallback even if every target is absent.
        if matched || spec.split(['/', '\\']).any(|part| part == "..") {
            return None;
        }
        probe(&config.base_url.as_ref()?.join(spec), &exists)
    }
}

fn probe(path: &Path, exists: &impl Fn(&str) -> bool) -> Option<String> {
    let base = relative(path)?;
    let stem = base.to_str()?;
    if exists(stem) {
        return Some(stem.to_owned());
    }
    EXTENSIONS
        .iter()
        .map(|ext| format!("{stem}.{ext}"))
        .chain(EXTENSIONS.iter().map(|ext| format!("{stem}/index.{ext}")))
        .find(|file| exists(file))
}

#[cfg(test)]
mod tests {
    use super::TsPaths;
    use crate::canonical::{index, postprocess::Level};
    use anyhow::Result;
    use rusqlite::Connection;
    use std::fs;

    #[test]
    fn extends_prefers_the_literal_file_then_appends_json_to_the_whole_stem() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::create_dir_all(root.join("apps/api"))?;
        let shared = r#"{"compilerOptions":{"baseUrl":".","paths":{"@lib/*":["src/*"]}}}"#;
        for name in ["tsconfig.base.json", "base", "missing.json.json"] {
            fs::write(root.join(name), shared)?;
        }
        fs::write(root.join("base.json"), "{}")?;
        let config = String::from("apps/api/tsconfig.json");
        for (extends, expected) in [
            ("../../tsconfig.base", Some("src/util.ts")),
            ("../../tsconfig.base/", Some("src/util.ts")),
            ("../../tsconfig.base.json", Some("src/util.ts")),
            ("../../base", Some("src/util.ts")),
            ("../../missing.json", None),
        ] {
            fs::write(
                root.join(&config),
                serde_json::json!({"extends": extends}).to_string(),
            )?;
            let paths = TsPaths::load(root, std::iter::once(&config));
            let target = paths.resolve("apps/api/main.ts", "@lib/util", |file| {
                file == "src/util.ts"
            });
            assert_eq!(target.as_deref(), expected, "{extends}");
        }
        Ok(())
    }

    #[test]
    fn edited_alias_refreshes_callers_even_when_their_source_is_unchanged() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        for name in ["one", "two"] {
            fs::create_dir(root.join(name))?;
            fs::write(
                root.join(name).join("worker.ts"),
                "export function run() {}",
            )?;
        }
        fs::write(
            root.join("app.ts"),
            "import {run} from '@/worker'; export function start(){run();}",
        )?;
        let config = |folder: &str| {
            fs::write(
                root.join("tsconfig.json"),
                serde_json::json!({"compilerOptions":{"paths":{"@/*":[format!("{folder}/*")]}}})
                    .to_string(),
            )
        };
        let db_path = root.join(".code-review-graph/graph.db");
        config("one")?;
        index(&root, &db_path, true, Level::Full, false)?;
        let db = Connection::open(&db_path)?;
        let target = || -> Result<String> {
            Ok(db.query_row("SELECT target_qualified FROM edges WHERE kind='CALLS' AND source_qualified LIKE '%/app.ts::start'",[],|r|r.get(0))?)
        };
        assert!(target()?.ends_with("/one/worker.ts::run"));
        config("two")?;
        index(&root, &db_path, false, Level::Full, false)?;
        assert!(target()?.ends_with("/two/worker.ts::run"));
        Ok(())
    }
}
