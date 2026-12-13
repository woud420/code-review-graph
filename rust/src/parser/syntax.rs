use crate::model::{ParsedFile, Symbol};
use sha2::{Digest, Sha256};
use tree_sitter::Node;

pub(super) fn field<'s>(node: Node<'_>, key: &str, source: &'s str) -> Option<&'s str> {
    node.child_by_field_name(key)
        .map(|v| &source[v.byte_range()])
}

// Walk tokens so comments, nested arguments and generic qualifiers do not
// change the declaration name. Only C# includes arity in its type identity.
pub(super) fn type_key(ty: Node<'_>, source: &str, csharp: bool) -> String {
    fn collect(out: &mut String, node: Node<'_>, source: &str, csharp: bool) {
        match node.kind() {
            "type_arguments" | "type_argument_list" | "template_argument_list" => {
                if csharp {
                    let count = node
                        .children(&mut node.walk())
                        .filter(|n| n.kind() == ",")
                        .count()
                        + 1;
                    out.push('`');
                    out.push_str(&count.to_string());
                }
            }
            "identifier" | "type_identifier" | "namespace_identifier" => {
                out.push_str(source[node.byte_range()].trim_start_matches('@'));
            }
            "." | "::" => out.push('.'),
            "comment" | "line_comment" | "block_comment" | "annotation" | "marker_annotation" => {}
            _ => {
                for child in node.children(&mut node.walk()) {
                    collect(out, child, source, csharp);
                }
            }
        }
    }
    let mut out = String::new();
    collect(&mut out, ty, source, csharp);
    out
}

pub(super) fn direct_target(fun: Node<'_>, source: &str, class: &str) -> Option<String> {
    match fun.kind() {
        "identifier" => Some(source[fun.byte_range()].to_owned()),
        "generic_function" => direct_target(fun.child_by_field_name("function")?, source, class),
        "scoped_identifier" => {
            fn segments(node: Node<'_>, source: &str, out: &mut Vec<String>) {
                match node.kind() {
                    "generic_type" | "generic_function" => {
                        if let Some(inner) = node
                            .child_by_field_name("type")
                            .or_else(|| node.child_by_field_name("function"))
                        {
                            segments(inner, source, out);
                        }
                    }
                    "scoped_identifier" | "scoped_type_identifier" => {
                        for key in ["path", "name"] {
                            if let Some(inner) = node.child_by_field_name(key) {
                                segments(inner, source, out);
                            }
                        }
                    }
                    "identifier" | "type_identifier" | "crate" | "self" | "super" => {
                        out.push(text(node, source).to_owned())
                    }
                    _ => {}
                }
            }
            let mut path = Vec::new();
            segments(fun, source, &mut path);
            if path.len() == 2 && path[0] == "Self" && !class.is_empty() {
                Some(format!("{class}.{}", path[1]))
            } else {
                (!path.is_empty()).then(|| path.join("::"))
            }
        }
        "attribute" | "field_expression" => {
            let receiver = field(fun, "object", source).or_else(|| field(fun, "value", source))?;
            let name = field(fun, "attribute", source).or_else(|| field(fun, "field", source))?;
            if receiver == "self" && !class.is_empty() {
                Some(format!("{class}.{name}"))
            } else if fun.kind() == "field_expression"
                || receiver.split('.').all(|part| {
                    !part.is_empty() && part.chars().all(|ch| ch == '_' || ch.is_alphanumeric())
                })
            {
                Some(format!("{receiver}.{name}"))
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) fn record(file: &mut ParsedFile, node: Node<'_>, name: &str, kind: &str) {
    file.symbols.push(Symbol {
        name: name.to_owned(),
        kind: kind.to_owned(),
        start_line: node.start_position().row + 1,
        end_line: node.end_position().row + 1,
    });
}

pub(super) fn text<'s>(node: Node<'_>, source: &'s str) -> &'s str {
    &source[node.byte_range()]
}

pub(super) fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk()).collect()
}

pub(super) fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|c| c.kind() == kind)
}

pub(super) fn qualified(owner: &str, name: &str) -> String {
    if owner.is_empty() {
        name.into()
    } else {
        format!("{owner}.{name}")
    }
}

pub(super) fn disambiguate(
    file: &ParsedFile,
    id: String,
    signature: impl serde::Serialize,
) -> String {
    if !file.syntax.declarations.contains_key(&id) {
        return id;
    }
    collision_id(id, signature, |key| {
        file.syntax.declarations.contains_key(key)
    })
}

pub(super) fn collision_id(
    id: String,
    signature: impl serde::Serialize,
    taken: impl Fn(&str) -> bool,
) -> String {
    let payload = serde_json::to_string(&signature).expect("serializable definition signature");
    let mut ascii = String::with_capacity(payload.len());
    for ch in payload.chars() {
        if ch < '\u{7f}' {
            ascii.push(ch);
        } else {
            use std::fmt::Write;
            for unit in ch.encode_utf16(&mut [0; 2]) {
                write!(ascii, "\\u{unit:04x}").expect("writing to string");
            }
        }
    }
    let suffix = hex::encode(&Sha256::digest(ascii)[..6]);
    let base = format!("{id}:S{suffix}");
    if !taken(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}:{n}"))
        .find(|v| !taken(v))
        .unwrap()
}

pub(super) fn collision_evidence(base: &str, several: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "collision_endpoint": base,
        "ambiguous_targets": &several[..several.len().min(20)],
        "ambiguous_target_count": several.len(),
        "ambiguous_targets_truncated": several.len() > 20,
        "confidence": 0.4,
        "confidence_tier": "AMBIGUOUS",
    })
}

pub(super) fn edge(file: &mut ParsedFile, node: Node<'_>, kind: &str, owner: &str, target: &str) {
    file.syntax.edges.push(crate::model::syntax::Edge {
        kind: kind.into(),
        owner: owner.into(),
        target: target.into(),
        line: node.start_position().row + 1,
        extra: serde_json::json!({}),
    });
}

pub(super) fn call(file: &mut ParsedFile, node: Node<'_>, caller: &str, callee: &str) {
    file.calls.push(crate::model::Call {
        caller: caller.into(),
        callee: callee.into(),
        line: node.start_position().row + 1,
    });
}

pub(super) fn resolve_local_calls(file: &mut ParsedFile) {
    use std::collections::HashMap;
    let mut by_name = HashMap::new();
    for symbol in &file.symbols {
        by_name
            .entry(symbol.name.rsplit('.').next().unwrap_or(&symbol.name))
            .or_insert(&symbol.name);
    }
    for call in &file.calls {
        let scoped = call
            .caller
            .rsplit_once('.')
            .map(|(parent, _)| qualified(parent, &call.callee));
        let target = scoped
            .filter(|s| file.syntax.declarations.contains_key(s))
            .or_else(|| by_name.get(call.callee.as_str()).map(|s| (*s).clone()));
        file.syntax
            .sites
            .entry(call.line)
            .or_default()
            .push(crate::model::syntax::Site {
                caller: call.caller.clone(),
                raw: call.callee.clone(),
                target,
                extra: serde_json::json!({}),
            });
    }
}
