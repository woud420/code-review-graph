mod callbacks;

use super::{field, import_target, text};
use crate::canonical::imports::rust;
use crate::model::ParsedFile;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use tree_sitter::Node;

#[derive(Default)]
pub(in crate::canonical) struct ExtraEdges {
    scopes: callbacks::Scopes,
    references: Vec<(Option<usize>, String, usize)>,
    defined: BTreeSet<String>,
    imported: BTreeMap<String, (String, String)>,
    submodule_imports: Vec<(String, usize)>,
    implements: Vec<(String, String, usize)>,
    rust_imports: BTreeMap<String, String>,
    rust_inline: BTreeSet<String>,
}

impl ExtraEdges {
    pub(super) fn collect(root: Node<'_>, source: &str, language: &str) -> Self {
        let mut facts = Self::default();
        if !matches!(language, "python" | "rust") {
            return facts;
        }
        let mut pending = vec![(root, None, None)];
        while let Some((node, owner, parent)) = pending.pop() {
            let line = node.start_position().row + 1;
            if language == "python" {
                facts.scopes.visit(node, parent, owner, source);
            }
            let mut owner = owner;
            match node.kind() {
                "function_item"
                | "function_signature_item"
                | "enum_item"
                | "trait_item"
                | "struct_item" => {
                    if parent == Some(root)
                        && let Some(name) = field(node, "name", source)
                    {
                        facts.defined.insert(name.to_owned());
                    }
                    owner = matches!(node.kind(), "function_item" | "function_signature_item")
                        .then_some(line);
                }
                "function_definition" | "class_definition" => {
                    let mut parent = parent;
                    if parent.is_some_and(|n| n.kind() == "decorated_definition") {
                        parent = parent.and_then(|n| n.parent());
                    }
                    if parent == Some(root)
                        && let Some(name) = field(node, "name", source)
                    {
                        facts.defined.insert(name.to_owned());
                    }
                    owner = if node.kind() == "class_definition" {
                        None
                    } else {
                        Some(line)
                    };
                }
                "import_statement" | "import_from_statement" => {
                    let module = field(node, "module_name", source);
                    let mut submodules = BTreeSet::new();
                    let mut c = node.walk();
                    for entry in node.children_by_field_name("name", &mut c) {
                        let name = field(entry, "name", source).unwrap_or(text(entry, source));
                        let local = field(entry, "alias", source).unwrap_or(name);
                        if let Some(module) = module
                            && submodules.insert(name)
                        {
                            let separator = if module.ends_with('.') { "" } else { "." };
                            facts
                                .submodule_imports
                                .push((format!("{module}{separator}{name}"), line));
                        }
                        if node.parent() != Some(root) || module.is_none() {
                            continue;
                        }
                        facts.imported.insert(
                            local.to_owned(),
                            (
                                module.unwrap_or(name).to_owned(),
                                if module.is_some() {
                                    name.to_owned()
                                } else {
                                    String::new()
                                },
                            ),
                        );
                    }
                }
                "attribute"
                    if language == "python"
                        && field(node, "object", source) == Some("self")
                        && callbacks::value_position(node, parent) =>
                {
                    if let Some(name) = field(node, "attribute", source) {
                        facts.references.push((owner, format!("self.{name}"), line));
                    }
                }
                "identifier"
                    if (language == "python" && callbacks::value_position(node, parent))
                        || (language == "rust"
                            && parent.is_some_and(|p| {
                                matches!(p.kind(), "arguments" | "argument_list" | "array" | "list")
                            })) =>
                {
                    let name = text(node, source);
                    if crate::parser::reference_name(name) {
                        facts.references.push((owner, name.to_owned(), line));
                    }
                }
                "use_declaration" if language == "rust" && parent == Some(root) => {
                    for (alias, original) in rust::bindings(node, source) {
                        if alias != "*" {
                            facts.rust_imports.entry(alias).or_insert(original);
                        }
                    }
                }
                "mod_item" if parent == Some(root) => {
                    crate::parser::rust::add_inline_items(node, source, &mut facts.rust_inline);
                }
                "impl_item" => {
                    if let (Some(ty), Some(tr)) = (
                        node.child_by_field_name("type"),
                        node.child_by_field_name("trait"),
                    ) {
                        let ty = rust::segments(ty, source);
                        let tr = rust::segments(tr, source);
                        if let Some(ty) = ty.last()
                            && !tr.is_empty()
                        {
                            facts.implements.push((ty.to_string(), tr.join("::"), line));
                        }
                    }
                }
                _ => {}
            }
            let mut c = node.walk();
            pending.extend(
                node.named_children(&mut c)
                    .map(|child| (child, owner, Some(node))),
            );
        }
        facts
    }

    pub(in crate::canonical) fn rust_scoped(
        &self,
        callee: &str,
        project: Option<&rust::Project>,
        path: &str,
    ) -> Option<String> {
        // Method receivers such as Builder::new().finish are expressions, not Rust paths.
        if !callee.split("::").all(|part| {
            !part.is_empty()
                && part
                    .trim_start_matches("r#")
                    .chars()
                    .all(|c| c == '_' || c.is_alphanumeric())
        }) {
            return None;
        }
        let (prefix, method) = callee.rsplit_once("::")?;
        if prefix == "Self" {
            return None;
        }
        if self.defined.contains(prefix) {
            return Some(format!("{path}::{prefix}.{method}"));
        }
        if self.rust_inline.contains(callee) {
            return Some(format!("{path}::{method}"));
        }
        let (first, rest) = prefix.split_once("::").unwrap_or((prefix, ""));
        let expanded = if let Some(original) = self.rust_imports.get(first) {
            if rest.is_empty() {
                original.clone()
            } else {
                format!("{original}::{rest}")
            }
        } else {
            prefix.to_owned()
        };
        project?.qualified_call(&expanded, method)
    }

    pub(in crate::canonical) fn rust_imported_call(
        &self,
        name: &str,
        project: Option<&rust::Project>,
    ) -> Option<String> {
        if self.defined.contains(name) {
            return None;
        }
        let file = project?.resolve(self.rust_imports.get(name)?)?;
        Some(format!("{}::{name}", file.display()))
    }

    pub(in crate::canonical) fn direct_name(&self, name: &str) -> bool {
        self.defined.contains(name) || self.imported.contains_key(name)
    }

    pub(in crate::canonical) fn rows(
        &self,
        root: &Path,
        file: &str,
        facts: &ParsedFile,
        paths: &BTreeSet<String>,
        project: Option<&rust::Project>,
    ) -> Vec<(&'static str, String, String, usize)> {
        let path = root.join(file).to_string_lossy().into_owned();
        let symbols: BTreeMap<_, _> = facts
            .symbols
            .iter()
            .map(|s| (s.start_line, &s.name))
            .collect();
        let mut out = Vec::new();
        for (owner, name, line) in &self.references {
            let target = if let Some(method) = name.strip_prefix("self.") {
                let Some(parent) = owner
                    .and_then(|line| symbols.get(&line))
                    .and_then(|symbol| facts.python.definitions.get(*symbol))
                    .and_then(|def| def.parent.as_deref())
                else {
                    continue;
                };
                let member = format!("{parent}.{method}");
                if !facts.python.definitions.contains_key(&member)
                    || facts.python.ambiguities.contains(&member)
                {
                    continue;
                }
                format!("{path}::{member}")
            } else if let Some(binding) = owner.and_then(|line| self.scopes.nested(line, name)) {
                let Some(symbol) = binding.and_then(|line| symbols.get(&line)) else {
                    continue;
                };
                format!("{path}::{symbol}")
            } else if self.defined.contains(name) {
                format!("{path}::{name}")
            } else if let Some(original) = self.rust_imports.get(name) {
                project
                    .and_then(|p| p.resolve(original))
                    .map(|file| format!("{}::{name}", file.display()))
                    .unwrap_or_else(|| name.to_owned())
            } else if let Some((module, original)) = self.imported.get(name) {
                import_target(file, module, "python", paths)
                    .map(|f| {
                        let path = root.join(f).to_string_lossy().into_owned();
                        if original.is_empty() {
                            path
                        } else {
                            format!("{path}::{original}")
                        }
                    })
                    .unwrap_or_else(|| name.clone())
            } else {
                continue;
            };
            let source = owner
                .and_then(|line| symbols.get(&line))
                .map(|name| format!("{path}::{name}"))
                .unwrap_or_else(|| path.clone());
            out.push(("REFERENCES", source, target, *line));
        }
        for (module, line) in &self.submodule_imports {
            if let Some(target) = import_target(file, module, "python", paths) {
                let target = root.join(target).to_string_lossy().into_owned();
                out.push(("IMPORTS_FROM", path.clone(), target, *line));
            }
        }
        for (ty, tr, line) in &self.implements {
            let target = if self.defined.contains(tr) {
                format!("{path}::{tr}")
            } else {
                let mut parts = tr.split("::");
                let head = parts.next().unwrap_or_default();
                let alias = self.rust_imports.get(head).map(|original| {
                    std::iter::once(original.as_str())
                        .chain(parts)
                        .collect::<Vec<_>>()
                        .join("::")
                });
                alias
                    .as_deref()
                    .into_iter()
                    .chain(std::iter::once(tr.as_str()))
                    .find_map(|name| {
                        let file = project?.resolve(name)?;
                        Some(format!("{}::{}", file.display(), name.rsplit("::").next()?))
                    })
                    .unwrap_or_else(|| tr.clone())
            };
            out.push(("IMPLEMENTS", format!("{path}::{ty}"), target, *line));
        }
        out
    }
}
