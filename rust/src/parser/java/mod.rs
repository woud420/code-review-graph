mod annotations;
mod calls;
mod events;
mod identity;
pub(crate) use identity::Previous;
#[cfg(test)]
mod tests;

use crate::model::{
    ParsedFile, Symbol,
    syntax::{Definition, Edge},
};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use tree_sitter::{Node, Parser};

fn text<'s>(n: Node<'_>, s: &'s str) -> &'s str {
    &s[n.byte_range()]
}
fn children(n: Node<'_>) -> Vec<Node<'_>> {
    n.named_children(&mut n.walk()).collect()
}
fn field<'s>(n: Node<'_>, key: &str, s: &'s str) -> Option<&'s str> {
    n.child_by_field_name(key).map(|child| text(child, s))
}
fn base_type(t: &str) -> &str {
    t.split(['<', '[']).next().unwrap_or(t).trim()
}
fn child<'n>(n: Node<'n>, kind: &str) -> Option<Node<'n>> {
    children(n).into_iter().find(|c| c.kind() == kind)
}
fn named_type(n: Node<'_>) -> bool {
    matches!(
        n.kind(),
        "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration"
    )
}
fn is_constructor(n: Node<'_>) -> bool {
    matches!(
        n.kind(),
        "constructor_declaration" | "compact_constructor_declaration"
    )
}
fn methods(n: Node<'_>) -> bool {
    n.kind() == "method_declaration" || is_constructor(n)
}
fn qualified(class: &str, name: &str) -> String {
    if class.is_empty() {
        name.into()
    } else {
        format!("{class}.{name}")
    }
}

type Bindings<'s> = HashMap<&'s str, &'s str>;

fn parameters<'s>(n: Node<'_>, s: &'s str) -> impl Iterator<Item = (&'s str, &'s str)> {
    n.child_by_field_name("parameters")
        .into_iter()
        .flat_map(children)
        .filter_map(move |p| Some((field(p, "name", s)?, field(p, "type", s)?)))
}

struct Input<'s> {
    test_file: bool,
    source: &'s str,
    file: ParsedFile,
    package: String,
    imports: HashMap<String, String>,
    fields: HashMap<String, Bindings<'s>>,
    method_indices: HashMap<usize, usize>,
    overloads: HashMap<String, Vec<String>>,
    type_parameters: HashSet<&'s str>,
}

pub(crate) fn parse(path: &Path, s: &str, previous: Vec<Previous>) -> Result<ParsedFile> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_java::LANGUAGE.into())?;
    let tree = parser.parse(s, None).context("parsing Java source")?;
    let n = tree.root_node();
    let mut input = Input {
        test_file: crate::model::test_file(&path.to_string_lossy(), None),
        source: s,
        file: Default::default(),
        package: String::new(),
        imports: Default::default(),
        fields: Default::default(),
        method_indices: Default::default(),
        overloads: Default::default(),
        type_parameters: Default::default(),
    };
    for item in children(n) {
        let path = children(item)
            .into_iter()
            .find(|c| matches!(c.kind(), "scoped_identifier" | "identifier"));
        if let Some(name) = path.map(|c| text(c, s)) {
            if item.kind() == "package_declaration" {
                input.package = name.into();
            }
            if item.kind() == "import_declaration" {
                let wildcard = child(item, "asterisk").is_some();
                let target = if wildcard {
                    format!("{name}.*")
                } else {
                    name.into()
                };
                input.imports.insert(
                    target.rsplit('.').next().unwrap_or(&target).into(),
                    target.clone(),
                );
                input.edge("IMPORTS_FROM", "<module>", &target, item, json!({}));
            }
        }
    }
    input.declarations(n, "");
    input.overloads = identity::reconcile(&mut input.file, previous);
    input.collect_calls(n, "", "<module>", &mut HashMap::new());
    Ok(input.file)
}

impl<'s> Input<'s> {
    fn edge(&mut self, kind: &str, owner: &str, target: &str, n: Node<'_>, extra: Value) {
        self.file.syntax.edges.push(Edge {
            kind: kind.into(),
            owner: owner.into(),
            target: target.into(),
            line: n.start_position().row + 1,
            extra,
        });
    }
    fn type_identity(&self, t: &str, spring: bool) -> String {
        let head = t.split('.').next().unwrap_or(t);
        if let Some(import) = self.imports.get(head) {
            return format!("{import}{}", &t[head.len()..]);
        }
        if self.package.is_empty()
            || (spring && self.imports.contains_key("*"))
            || (t.contains('.') && head.starts_with(char::is_lowercase))
        {
            t.into()
        } else {
            format!("{}.{t}", self.package)
        }
    }
    fn declarations(&mut self, n: Node<'_>, class: &str) {
        let s = self.source;
        let mut nested = class.to_owned();
        if let Some(name) = field(n, "name", s) {
            let mut extra = json!({});
            let mut kind = None;
            let mut identity = qualified(class, name);
            if named_type(n) {
                nested = identity.clone();
                kind = Some("Class");
                self.class_metadata(n, &nested, &mut extra);
                if n.kind() == "record_declaration" {
                    self.fields
                        .entry(nested.clone())
                        .or_default()
                        .extend(parameters(n, s));
                }
            } else if methods(n) {
                let dec = annotations::decorators(n, s);
                kind = Some(
                    if dec.iter().any(|d| {
                        matches!(
                            d.as_str(),
                            "Test"
                                | "ParameterizedTest"
                                | "RepeatedTest"
                                | "TestFactory"
                                | "TestTemplate"
                        )
                    }) || name.starts_with("test_")
                        || name.starts_with("Test")
                    {
                        "Test"
                    } else {
                        "Function"
                    },
                );
            }
            if let Some(kind) = kind {
                let decorators = annotations::decorators(n, s);
                let params = if methods(n) {
                    field(n, "parameters", s).map(str::to_owned)
                } else {
                    None
                };
                if self.file.syntax.declarations.contains_key(&identity) {
                    let modifiers = (!decorators.is_empty()).then(|| decorators.join(","));
                    identity = identity::suffix(
                        &identity,
                        kind,
                        params.as_deref(),
                        modifiers.as_deref(),
                        |id| self.file.syntax.declarations.contains_key(id),
                    );
                }
                if methods(n) {
                    self.method_indices.insert(n.id(), self.file.symbols.len());
                    self.method_metadata(n, class, &identity, &mut extra);
                    self.events(n, &identity, &mut extra);
                }
                let doc = n
                    .prev_named_sibling()
                    .filter(|c| {
                        c.kind() == "block_comment"
                            && c.end_position().row + 1 >= n.start_position().row
                    })
                    .and_then(|c| text(c, s).strip_prefix("/**"))
                    .and_then(|d| d.strip_suffix("*/"))
                    .map(|d| {
                        d.trim()
                            .lines()
                            .map(|l| l.trim().trim_start_matches('*').trim())
                            .collect::<Vec<_>>()
                            .join("\n")
                    });
                self.file.syntax.declarations.insert(
                    identity.clone(),
                    Definition {
                        params,
                        returns: None,
                        modifiers: None,
                        decorators,
                        extra,
                        doc,
                    },
                );
                self.file.symbols.push(Symbol {
                    name: identity,
                    kind: kind.into(),
                    start_line: n.start_position().row + 1,
                    end_line: n.end_position().row + 1,
                });
            }
        }
        if n.kind() == "type_parameter"
            && let Some(name) = child(n, "type_identifier")
        {
            self.type_parameters.insert(text(name, s));
        }
        if n.kind() == "field_declaration"
            && let Some(t) = field(n, "type", s)
        {
            for d in children(n)
                .into_iter()
                .filter(|c| c.kind() == "variable_declarator")
            {
                if let Some(name) = field(d, "name", s) {
                    self.fields.entry(class.into()).or_default().insert(name, t);
                }
            }
        }
        for c in children(n) {
            self.declarations(c, &nested);
        }
    }
}
