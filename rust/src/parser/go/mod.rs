mod imports;
mod package;
mod receivers;
mod scopes;

use crate::model::go::{Definition, Selector};
use crate::model::{Call, ParsedFile, Symbol};
pub(crate) use imports::{local_dir, package_dir};
use serde_json::{Value, json};
use std::path::Path;
use tree_sitter::Node;

fn text<'s>(node: Node<'_>, s: &'s str) -> &'s str {
    &s[node.byte_range()]
}
fn field<'s>(node: Node<'_>, key: &str, s: &'s str) -> Option<&'s str> {
    node.child_by_field_name(key).map(|n| text(n, s))
}
fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk()).collect()
}
fn first(node: Node<'_>) -> Option<Node<'_>> {
    node.named_children(&mut node.walk())
        .find(|n| n.kind() != "comment")
}

fn doc(node: Node<'_>, source: &str) -> Option<String> {
    let mut row = node.start_position().row;
    let mut comments = Vec::new();
    let mut previous = node.prev_named_sibling();
    while let Some(p) = previous {
        if p.kind() != "comment" || p.end_position().row + 1 < row {
            break;
        }
        let t = text(p, source).trim();
        if let Some(line) = t.strip_prefix("//") {
            let line = line.strip_prefix(' ').unwrap_or(line);
            if !line.starts_with("go:") && !line.starts_with("line ") {
                comments.push(line.to_owned());
            }
        } else if comments.is_empty() && (t.starts_with("/**") || t.starts_with("/*!")) {
            let body = t[3..].strip_suffix("*/")?.trim();
            return Some(
                body.lines()
                    .map(|l| l.trim().trim_start_matches('*').trim_start())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        } else {
            break;
        }
        row = p.start_position().row;
        previous = p.prev_named_sibling();
    }
    comments.reverse();
    (!comments.is_empty()).then(|| comments.join("\n"))
}

fn base<'a>(mut n: Node<'_>, source: &'a str) -> Option<&'a str> {
    while matches!(
        n.kind(),
        "generic_type" | "pointer_type" | "parenthesized_type"
    ) {
        n = first(n)?;
    }
    matches!(n.kind(), "type_identifier" | "qualified_type").then(|| text(n, source))
}

fn embeddings(spec: Node<'_>, s: &str) -> Vec<String> {
    let Some(ty) = spec.child_by_field_name("type") else {
        return Vec::new();
    };
    let fields = match ty.kind() {
        "struct_type" => first(ty).map(children).unwrap_or_default(),
        "interface_type" => children(ty),
        _ => return Vec::new(),
    };
    fields
        .into_iter()
        .filter_map(|n| {
            let elem = match n.kind() {
                "field_declaration" if n.child_by_field_name("name").is_none() => {
                    n.child_by_field_name("type")?
                }
                "type_elem" => {
                    let mut terms = n
                        .named_children(&mut n.walk())
                        .filter(|t| t.kind() != "comment")
                        .collect::<Vec<_>>();
                    if terms.len() != 1 {
                        return None;
                    }
                    let term = terms.pop()?;
                    if !matches!(
                        term.kind(),
                        "generic_type" | "type_identifier" | "qualified_type"
                    ) {
                        return None;
                    }
                    term
                }
                _ => return None,
            };
            base(elem, s).map(str::to_owned)
        })
        .collect()
}

fn add(f: &mut ParsedFile, n: Node<'_>, name: String, kind: &str, details: Definition) {
    f.go.declarations.insert(name.clone(), details);
    f.symbols.push(Symbol {
        name,
        kind: kind.into(),
        start_line: n.start_position().row + 1,
        end_line: n.end_position().row + 1,
    });
}

fn classes(f: &mut ParsedFile, decl: Node<'_>, s: &str) {
    let grouped = decl.children(&mut decl.walk()).any(|c| c.kind() == "(");
    for spec in children(decl)
        .into_iter()
        .filter(|n| n.kind() == "type_spec")
    {
        if let Some(name) = field(spec, "name", s) {
            let span = if grouped { spec } else { decl };
            add(
                f,
                span,
                name.into(),
                "Class",
                Definition {
                    doc: doc(span, s),
                    bases: embeddings(spec, s),
                    ..Default::default()
                },
            );
        }
    }
}

fn calls(
    f: &mut ParsedFile,
    top: Node<'_>,
    s: &str,
    caller: &str,
    parent: Option<&str>,
    imports: &package::Imports,
    bare_sites: &mut Vec<(usize, usize)>,
) {
    let mut locals = scopes::Bindings::default();
    if top.kind() == "block"
        && let Some(function) = top.parent()
    {
        locals.signature(function, top, s);
    }
    let mut pending = vec![(top, top)];
    while let Some((n, scope)) = pending.pop() {
        let scope = locals.visit(n, scope, s);
        if n.kind() == "call_expression"
            && let Some(fun) = n.child_by_field_name("function")
        {
            let line = n.start_position().row + 1;
            let mut callee = None;
            if matches!(fun.kind(), "identifier" | "type_identifier") {
                let name = text(fun, s);
                bare_sites.push((f.calls.len(), n.start_byte()));
                if fun.kind() != "identifier"
                    || matches!(name, "_" | "init")
                    || imports.shadows(name)
                    || locals.receiver(name)
                    || locals.shadows(name, n.start_byte())
                {
                    f.go.shadowed.insert(f.calls.len(), n.start_byte());
                }
                callee = Some(name.to_owned());
            } else if fun.kind() == "selector_expression"
                && let (Some(mut receiver), Some(name)) =
                    (fun.child_by_field_name("operand"), field(fun, "field", s))
            {
                while receiver.kind() == "parenthesized_expression"
                    && let Some(child) = first(receiver)
                {
                    receiver = child;
                }
                if receiver.kind() == "unary_expression"
                    && receiver.child(0).is_some_and(|op| op.kind() == "*")
                    && let Some(v) = receiver.child_by_field_name("operand")
                {
                    receiver = v;
                }
                let value = text(receiver, s);
                let binding = parent
                    .filter(|_| locals.receiver(value) && !locals.shadows(value, n.start_byte()));
                let raw = format!("{}.{name}", binding.unwrap_or(value));
                f.go.selectors.entry(line).or_default().push(Selector {
                    caller: caller.into(),
                    raw: raw.clone(),
                    receiver: value.into(),
                    own: binding.is_some(),
                    origin: if locals.receiver(value) {
                        None
                    } else {
                        locals
                            .origin(value, n.start_byte())
                            .or_else(|| receivers::expression(receiver, s))
                    },
                });
                callee = Some(raw);
            }
            if let Some(callee) = callee {
                f.calls.push(Call {
                    caller: caller.into(),
                    callee,
                    line,
                });
            }
        }
        if n.kind() == "type_declaration" {
            classes(f, n, s);
            continue;
        }
        let skip = if n.kind() == "if_statement"
            && field(n, "condition", s).is_some_and(|v| v.trim_matches(['(', ')', ' ']) == "false")
        {
            n.child_by_field_name("consequence")
        } else {
            None
        };
        pending.extend(
            children(n)
                .into_iter()
                .rev()
                .filter(|v| Some(*v) != skip)
                .map(|v| (v, scope)),
        );
    }
}

fn retain_repeated_sites(f: &mut ParsedFile, sites: &[(usize, usize)]) {
    let mut seen = std::collections::HashMap::new();
    for line in sites.chunk_by(|a, b| f.calls[a.0].line == f.calls[b.0].line) {
        if line.len() < 2 {
            continue;
        }
        seen.clear();
        for &(index, offset) in line {
            let call = &f.calls[index];
            if let Some(previous) = seen.insert((&call.caller, &call.callee), (index, offset)) {
                f.go.repeated.extend([previous, (index, offset)]);
            }
        }
    }
}

pub fn extract(path: &Path, root: Node<'_>, s: &str) -> ParsedFile {
    let mut f = ParsedFile::default();
    let mut bare_sites = Vec::new();
    let imports = package::collect(path, root, s, &mut f.go);
    let test_file = crate::model::test_file(&path.to_string_lossy(), None);
    for n in children(root) {
        match n.kind() {
            "type_declaration" => classes(&mut f, n, s),
            "import_declaration" | "package_clause" | "comment" => {}
            "method_declaration" | "function_declaration" => {
                let Some(name) = field(n, "name", s) else {
                    continue;
                };
                let receiver = n.child_by_field_name("receiver");
                let param = receiver.and_then(first);
                let parent = param
                    .and_then(|p| p.child_by_field_name("type"))
                    .and_then(|v| base(v, s));
                let var = param.and_then(|p| field(p, "name", s));
                let ident = parent.map_or_else(|| name.to_owned(), |p| format!("{p}.{name}"));
                let details = Definition {
                    result: receivers::result(n, s),
                    params: receiver
                        .or_else(|| n.child_by_field_name("parameters"))
                        .map(|v| text(v, s).to_owned()),
                    doc: doc(n, s),
                    extra: var.map_or(Value::Null, |v| json!({"go_receiver":v})),
                    ..Default::default()
                };
                let is_test = super::test_function(name, test_file);
                add(
                    &mut f,
                    n,
                    ident.clone(),
                    if is_test { "Test" } else { "Function" },
                    details,
                );
                if let Some(body) = n.child_by_field_name("body") {
                    calls(&mut f, body, s, &ident, parent, &imports, &mut bare_sites);
                }
            }
            _ => calls(&mut f, n, s, "<module>", None, &imports, &mut bare_sites),
        }
    }
    retain_repeated_sites(&mut f, &bare_sites);
    f
}
