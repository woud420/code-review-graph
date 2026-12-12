use super::{Module, Resolver, Target};
use crate::model::Import;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// Local lookup takes the first declaration. Imported names must be unique.
struct Leaf {
    first: usize,
    multiple: bool,
}

pub(super) struct Scope {
    leaves: HashMap<String, Leaf>,
    imported_files: BTreeSet<String>,
}

pub(super) fn scopes(modules: &BTreeMap<String, Module>) -> HashMap<String, Scope> {
    let root_is_package = modules.contains_key("__init__.py");
    let mut scopes = HashMap::new();
    for (file, module) in modules {
        if !crate::parser::has_extension(file, "py") {
            continue;
        }
        let facts = &module.facts;
        let mut leaves = HashMap::with_capacity(facts.symbols.len());
        for (first, symbol) in facts.symbols.iter().enumerate() {
            let leaf = symbol.name.rsplit('.').next().unwrap();
            leaves
                .entry(leaf.to_owned())
                .and_modify(|entry: &mut Leaf| entry.multiple = true)
                .or_insert(Leaf {
                    first,
                    multiple: false,
                });
        }
        let imported_files = facts
            .imports
            .iter()
            .chain(facts.python.scoped_imports.iter().map(|i| &i.binding))
            .filter_map(|import| {
                python_file(
                    modules,
                    &python_base(file, &import.module, root_is_package)?,
                )
            })
            .collect();
        scopes.insert(
            file.clone(),
            Scope {
                leaves,
                imported_files,
            },
        );
    }
    scopes
}

fn python_base(from: &str, specifier: &str, root_is_package: bool) -> Option<String> {
    let rest = specifier.trim_start_matches('.');
    let dots = specifier.len() - rest.len();
    let mut parts: Vec<_> = Vec::new();
    if dots > 0 {
        if let Some((package, _)) = from.rsplit_once('/') {
            parts.extend(package.split('/'));
        }
        for _ in 1..dots {
            parts.pop()?;
        }
        if parts.is_empty() && !root_is_package {
            return None;
        }
    } else if rest.is_empty() {
        return None;
    }
    if !rest.is_empty() {
        for part in rest.split('.') {
            if part.is_empty() || !part.chars().all(|c| c == '_' || c.is_alphanumeric()) {
                return None;
            }
            parts.push(part);
        }
    }
    Some(parts.join("/"))
}

fn python_file(modules: &BTreeMap<String, Module>, base: &str) -> Option<String> {
    let package = if base.is_empty() {
        "__init__.py".to_owned()
    } else {
        format!("{base}/__init__.py")
    };
    [package, format!("{base}.py")]
        .into_iter()
        .find(|p| modules.contains_key(p))
}

impl Resolver {
    pub(super) fn python_import(
        &self,
        file: &str,
        import: &Import,
        suffix: &str,
        member: String,
    ) -> Option<Target> {
        let base = python_base(
            file,
            &import.module,
            self.modules.contains_key("__init__.py"),
        )?;
        let module = if import.module.starts_with('.') {
            python_file(&self.modules, &base)
        } else {
            crate::model::python_modules::absolute_module(file, &import.module, |p| {
                self.modules.contains_key(p)
            })
        };
        let base = module
            .as_deref()
            .and_then(|p| {
                p.strip_suffix("/__init__.py")
                    .or_else(|| p.strip_suffix(".py"))
            })
            .filter(|_| !import.module.starts_with('.'))
            .map_or(base, str::to_owned);

        // "from pkg import x" can bind pkg.x when x is a submodule. An
        // explicit export from __init__.py wins, except when it is this very import.
        let could_be_submodule = import.imported != "*"
            && !suffix.is_empty()
            && module.as_deref().is_none_or(|path| {
                (path == "__init__.py" || path.ends_with("/__init__.py"))
                    && !self.modules[path].facts.exports.iter().any(|e| {
                        e.name == import.imported
                            && !(path == file && e.local == import.local && e.module.is_none())
                    })
            });
        if could_be_submodule {
            let child = if base.is_empty() {
                import.imported.clone()
            } else {
                format!("{base}/{}", import.imported)
            };
            if let Some(child) = python_file(&self.modules, &child) {
                return Some((child, suffix.to_owned()));
            }
        }
        Some((module?, member))
    }

    pub(super) fn python_call(
        &self,
        scope: &Scope,
        file: &str,
        caller: &str,
        name: &str,
        line: usize,
    ) -> Option<Target> {
        let facts = &self.modules[file].facts;
        let local = scope
            .leaves
            .get(name)
            .map(|leaf| facts.symbols[leaf.first].name.as_str());
        let identity = local.unwrap_or(name);
        if facts.python.ambiguities.contains(identity) {
            return (caller.split(":S").next() == Some(identity))
                .then(|| (file.to_owned(), caller.to_owned()));
        }
        if let Some(local) = local {
            return Some((file.to_owned(), local.to_owned()));
        }
        if name.contains('.') {
            return self.resolve_binding(file, name, line);
        }
        if let Some(target) = self.resolve_binding(file, name, 0) {
            return Some(target);
        }
        let mut candidates = scope.imported_files.iter().filter_map(|path| {
            self.python
                .get(path)?
                .leaves
                .get(name)
                .map(|leaf| (path, leaf))
        });
        let (path, leaf) = candidates.next()?;
        if leaf.multiple || candidates.next().is_some() {
            return None;
        }
        Some((
            path.clone(),
            self.modules[path].facts.symbols[leaf.first].name.clone(),
        ))
    }

    pub(super) fn python_member(
        &self,
        file: &str,
        member: &crate::model::PythonMember,
    ) -> Option<(Target, bool)> {
        use crate::model::PythonType;
        let class = match &member.receiver {
            PythonType::Builtin => return None,
            PythonType::Named(annotation) | PythonType::Parameter(annotation) => {
                self.resolve_binding(file, annotation_name(annotation, None)?, member.line)?
            }
            PythonType::Returned { callee, element } => {
                let callee = self.resolve(file, &member.caller, callee, member.line)?;
                let module = &self.modules[&callee.0];
                if module
                    .facts
                    .symbols
                    .iter()
                    .any(|s| s.name == callee.1 && s.kind == "Class")
                {
                    if element.is_some() {
                        return None;
                    }
                    callee
                } else {
                    let definition = module.facts.python.definitions.get(&callee.1)?;
                    let annotation = annotation_name(definition.returns.as_deref()?, *element)?;
                    if definition.parent.is_some() {
                        return None;
                    }
                    let result = self.resolve_binding(&callee.0, annotation, 0)?;
                    if result.0 != file
                        && !self.python.get(file)?.imported_files.contains(&result.0)
                    {
                        return None;
                    }
                    result
                }
            }
        };
        let mut pending = vec![class];
        let mut seen = HashSet::new();
        while let Some((path, class)) = pending.pop() {
            if !seen.insert((path.clone(), class.clone())) {
                continue;
            }
            let module = &self.modules[&path];
            let method = format!("{class}.{}", member.attr);
            if let Some(def) = module.facts.python.definitions.get(&method) {
                let property = !member.class_receiver
                    && def
                        .modifiers
                        .as_deref()
                        .is_some_and(|m| m.split(',').any(|v| v == "property"));
                if !member.property || property {
                    return Some(((path, method), property));
                }
                return None;
            }
            for base in module
                .facts
                .python
                .definitions
                .get(&class)?
                .bases
                .iter()
                .rev()
            {
                if let Some(parent) = self.resolve_binding(&path, base, 0) {
                    pending.push(parent);
                }
            }
        }
        None
    }
}

pub(crate) fn annotation_name(annotation: &str, index: Option<usize>) -> Option<&str> {
    let value = annotation.trim().trim_matches(['\'', '"']).trim();
    if let Some(index) = index {
        let items = value
            .strip_prefix("tuple[")
            .or_else(|| value.strip_prefix("Tuple["))?
            .strip_suffix(']')?;
        let mut depth = 0;
        let mut start = 0;
        let mut position = 0;
        for (i, c) in items
            .char_indices()
            .chain(std::iter::once((items.len(), ',')))
        {
            match c {
                '[' | '(' => depth += 1,
                ']' | ')' => depth -= 1,
                ',' if depth == 0 => {
                    if position == index {
                        return annotation_name(&items[start..i], None);
                    }
                    position += 1;
                    start = i + 1;
                }
                _ => {}
            }
        }
        return None;
    }
    if let Some(inner) = value
        .strip_prefix("Optional[")
        .or_else(|| value.strip_prefix("typing.Optional["))
        .and_then(|v| v.strip_suffix(']'))
    {
        return annotation_name(inner, None);
    }
    if value.contains('|') {
        let mut options = value.split('|').map(str::trim).filter(|s| *s != "None");
        let first = options.next()?;
        return options.next().is_none().then_some(first);
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use crate::graph::{Graph, MODULE};
    use anyhow::Result;
    use std::{collections::BTreeSet, fs};

    #[test]
    fn resolves_python_package_relative_aliases_and_absolute_modules() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(root.join("pkg/sub"))?;
        fs::write(root.join("pkg/lib.py"), "def run(): pass\n")?;
        fs::write(root.join("utils.py"), "def stray(): pass\n")?;
        fs::write(
            root.join("pkg/invalid.py"),
            "from ..utils import stray\nstray()\n",
        )?;
        fs::write(
            root.join("pkg/__init__.py"),
            "from . import lib\nfrom .lib import run as forwarded\n",
        )?;
        fs::write(
            root.join("pkg/__main__.py"),
            "from .lib import run\nrun()\n",
        )?;
        fs::write(
            root.join("pkg/sub/use.py"),
            concat!(
                "from .. import forwarded as f\n",
                "from .. import lib as util\n",
                "import pkg.lib\n",
                "import pkg.lib as mod\n",
                "from external import run as external\n",
                "def forwarded(): f()\n",
                "def submodule(): util.run()\n",
                "def dotted(): pkg.lib.run()\n",
                "def aliased(): mod.run()\n",
                "def unknown(): external()\n",
            ),
        )?;
        let mut graph = Graph::open(&root.join("index.db"))?;
        graph.sync(root, true)?;
        let callers: BTreeSet<_> = graph
            .callers("pkg/lib.py::run")?
            .into_iter()
            .map(|hit| hit.name)
            .collect();
        assert_eq!(
            callers,
            [MODULE, "forwarded", "submodule", "dotted", "aliased"]
                .map(str::to_owned)
                .into()
        );
        assert!(graph.callees("pkg/sub/use.py::unknown")?.is_empty());
        assert!(graph.callers("utils.py::stray")?.is_empty());
        fs::write(root.join("pkg/lib.py"), "def renamed(): pass\n")?;
        fs::write(
            root.join("pkg/__init__.py"),
            "from .lib import renamed as forwarded\n",
        )?;
        assert_eq!(graph.sync(root, false)?.files_parsed, 2);
        let after = graph.callers("pkg/lib.py::renamed")?;
        assert_eq!(
            after.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["forwarded"]
        );
        Ok(())
    }

    #[test]
    fn local_leaf_prefers_the_first_definition_over_later_and_imported_matches() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::write(root.join("lib.py"), "def run(): pass\n")?;
        fs::write(
            root.join("use.py"),
            concat!(
                "from lib import run\n",
                "class Z:\n    def run(self): pass\n",
                "class A:\n    def run(self): pass\n",
                "def start(): run()\n",
            ),
        )?;
        let mut graph = Graph::open(&root.join("index.db"))?;
        graph.sync(root, true)?;
        let hits = graph.callees("use.py::start")?;
        assert_eq!(
            hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["Z.run"]
        );
        Ok(())
    }

    #[test]
    fn imported_leaf_must_be_unique_within_and_across_modules() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let a = "class A:\n    def run(self): pass\n";
        let b = "class B:\n    def run(self): pass\n";
        fs::write(
            root.join("use.py"),
            "import lib\nimport other\ndef start(): run()\n",
        )?;
        fs::write(root.join("lib.py"), format!("{a}{b}"))?;
        fs::write(root.join("other.py"), "pass\n")?;
        let mut graph = Graph::open(&root.join("index.db"))?;
        graph.sync(root, true)?;
        assert!(graph.callees("use.py::start")?.is_empty());

        fs::write(root.join("lib.py"), a)?;
        graph.sync(root, false)?;
        let hits = graph.callees("use.py::start")?;
        assert_eq!(
            hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["A.run"]
        );

        fs::write(root.join("other.py"), b)?;
        graph.sync(root, false)?;
        assert!(graph.callees("use.py::start")?.is_empty());
        Ok(())
    }
}
