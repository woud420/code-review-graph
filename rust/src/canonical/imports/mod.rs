pub(crate) mod rust;
pub(super) mod typescript;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct ImportDetails {
    statements: BTreeMap<usize, Statement>,
}

struct Statement {
    module: Option<String>,
    imported: Vec<String>,
    context: Option<&'static str>,
}

impl ImportDetails {
    pub(super) fn observe(&mut self, node: Node<'_>, source: &str, language: &str) {
        if language != "python"
            || !matches!(node.kind(), "import_statement" | "import_from_statement")
        {
            return;
        }
        let mut context = None;
        let mut child = node;
        while let Some(parent) = child.parent() {
            if parent.kind() == "function_definition" && context.is_none() {
                context = Some("deferred");
            }
            if parent.kind() == "if_statement"
                && let Some(condition) = parent.child_by_field_name("condition")
            {
                let expr = source[condition.byte_range()].trim();
                let (negated, term) = expr
                    .strip_prefix("not ")
                    .map(|v| (true, v))
                    .unwrap_or((false, expr));
                let type_only = matches!(
                    term,
                    "False"
                        | "0"
                        | "TYPE_CHECKING"
                        | "typing.TYPE_CHECKING"
                        | "typing_extensions.TYPE_CHECKING"
                );
                let consequence = parent.child_by_field_name("consequence") == Some(child);
                if type_only && consequence != negated {
                    context = Some("type_only");
                }
            }
            child = parent;
        }
        let mut cursor = node.walk();
        let imported = node
            .children_by_field_name("name", &mut cursor)
            .map(|n| source[n.child_by_field_name("name").unwrap_or(n).byte_range()].to_owned())
            .collect();
        let module = node
            .child_by_field_name("module_name")
            .map(|n| source[n.byte_range()].to_owned());
        self.statements.insert(
            node.start_position().row + 1,
            Statement {
                module,
                imported,
                context,
            },
        );
    }

    pub(super) fn extra(
        &self,
        root: &Path,
        relative: &str,
        raw: &str,
        target: &str,
        line: usize,
        paths: &BTreeSet<String>,
    ) -> Value {
        let Some(stmt) = self.statements.get(&line) else {
            return json!({});
        };
        let mut context = stmt.context;
        if context != Some("type_only")
            && stmt.module.as_deref() == Some(raw)
            && target.ends_with("/__init__.py")
            && let Some(package) = Path::new(target).parent()
            && root.join(relative).starts_with(package)
            && !stmt.imported.is_empty()
            && stmt.imported.iter().all(|n| {
                let spec = format!(
                    "{}{n}",
                    if raw.ends_with('.') {
                        raw.to_owned()
                    } else {
                        format!("{raw}.")
                    }
                );
                import_target(relative, &spec, "python", paths).is_some()
            })
        {
            context = Some("parent_package");
        }
        let mut extra = json!({});
        if let Some(value) = context {
            extra["import_context"] = value.into();
        }
        extra
    }
}

pub(super) fn import_target(
    file: &str,
    module: &str,
    language: &str,
    paths: &BTreeSet<String>,
) -> Option<String> {
    let parent = Path::new(file).parent()?;
    let mut candidates = Vec::new();
    if language == "python" {
        if !module.starts_with('.') {
            return crate::model::python_modules::absolute_module(file, module, |p| {
                paths.contains(p)
            });
        }
        let module_name = module.trim_start_matches('.');
        let depth = module.len() - module_name.len();
        let mut dir = if depth == 0 {
            PathBuf::new()
        } else {
            parent.to_owned()
        };
        for _ in 1..depth {
            if !dir.pop() {
                return None;
            }
        }
        if !module_name.is_empty() {
            dir.extend(module_name.split('.'));
        }
        candidates.push(dir.with_extension("py"));
        candidates.push(dir.join("__init__.py"));
    } else if module.starts_with("./") || module.starts_with("../") {
        let mut dir = parent.to_owned();
        for part in Path::new(module).components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir if dir.pop() => {}
                Component::Normal(name) => dir.push(name),
                _ => return None,
            }
        }
        candidates.push(dir.clone());
        if matches!(
            dir.extension().and_then(|s| s.to_str()),
            Some("js" | "jsx" | "mjs" | "cjs")
        ) {
            for extension in ["ts", "tsx", "mts", "cts"] {
                candidates.push(dir.with_extension(extension));
            }
        } else if dir.extension().is_none() {
            for extension in ["ts", "tsx", "js", "jsx", "mts", "cts", "mjs", "cjs"] {
                candidates.push(dir.with_extension(extension));
                candidates.push(dir.join("index").with_extension(extension));
            }
        }
    }
    candidates
        .into_iter()
        .filter_map(|p| {
            p.to_str()
                .map(|s| s.replace(std::path::MAIN_SEPARATOR, "/"))
        })
        .find(|p| paths.contains(p))
}
