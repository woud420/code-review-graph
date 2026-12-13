mod scopes;

use super::syntax::{collision_id, direct_target, field, qualified, record, text};
use crate::model::{Call, ParsedFile, syntax::Site};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
};
use tree_sitter::Node;

fn module_item_name<'s>(node: Node<'_>, source: &'s str) -> Option<&'s str> {
    match node.kind() {
        "struct_item"
        | "enum_item"
        | "trait_item"
        | "function_item"
        | "function_signature_item" => field(node, "name", source),
        _ => None,
    }
}

pub(crate) fn add_inline_items(node: Node<'_>, source: &str, names: &mut BTreeSet<String>) {
    let (Some(module), Some(body)) = (
        field(node, "name", source),
        node.child_by_field_name("body"),
    ) else {
        return;
    };
    for item in body.named_children(&mut body.walk()) {
        if let Some(name) = module_item_name(item, source) {
            names.insert(format!("{module}::{name}"));
        }
    }
}

struct Symbols {
    test_file: bool,
    names: HashSet<String>,
}

pub(super) fn extract(root: Node<'_>, source: &str, path: &Path) -> ParsedFile {
    let mut file = ParsedFile::default();
    let mut cursor = root.walk();
    file.syntax.rust_module_items = root
        .named_children(&mut cursor)
        .filter_map(|node| module_item_name(node, source).map(str::to_owned))
        .collect();
    let mut symbols = Symbols {
        test_file: crate::model::test_file(&path.to_string_lossy(), None),
        names: HashSet::new(),
    };
    walk(
        root,
        source,
        &mut file,
        "",
        "<module>",
        &mut symbols,
        &mut Vec::new(),
    );
    for site in file.syntax.sites.values_mut().flatten() {
        if symbols.names.contains(&site.raw) {
            site.target = Some(site.raw.clone());
        }
    }
    resolve_variants(&mut file, root, source);
    file
}

fn resolve_variants(file: &mut ParsedFile, root: Node<'_>, source: &str) {
    let mut variants = HashMap::new();
    for symbol in &file.symbols {
        if let Some((base, _)) = symbol.name.split_once(":S") {
            variants
                .entry(base)
                .or_insert_with(|| vec![base])
                .push(&symbol.name);
        }
    }
    if variants.is_empty() {
        return;
    }
    let inline = std::cell::LazyCell::new(|| {
        let mut names = BTreeSet::new();
        for node in root
            .named_children(&mut root.walk())
            .filter(|n| n.kind() == "mod_item")
        {
            add_inline_items(node, source, &mut names);
        }
        names
    });
    for (index, call) in file.calls.iter_mut().enumerate() {
        if file.syntax.rust_locals.contains_key(&index) {
            continue;
        }
        let scoped;
        let name = match call.callee.split_once("::") {
            // Inline functions share file-level identities, unlike associated methods.
            Some((module, item))
                if variants.contains_key(item)
                    && !file.syntax.rust_module_items.contains(module)
                    && inline.contains(&call.callee) =>
            {
                item
            }
            Some((ty, method)) => {
                scoped = qualified(ty, method);
                &scoped
            }
            None => &call.callee,
        };
        let Some((&base, candidates)) = variants.get_key_value(name) else {
            continue;
        };
        call.callee = base.to_owned();
        let sites = file.syntax.sites.entry(call.line).or_default();
        let site = if let Some(site) = sites
            .iter_mut()
            .find(|s| s.caller == call.caller && s.raw == base)
        {
            site
        } else {
            sites.push_mut(Site {
                caller: call.caller.clone(),
                raw: base.into(),
                target: None,
                extra: serde_json::json!({}),
            })
        };
        if candidates.contains(&call.caller.as_str()) {
            site.target = Some(call.caller.clone());
        } else {
            site.target = None;
            let mut extra = super::syntax::collision_evidence(base, candidates);
            if let Some(receiver) = site.extra.get("receiver") {
                extra["receiver"] = receiver.clone();
            }
            site.extra = extra;
        }
    }
}

pub(crate) fn attributes<'a>(node: Node<'_>, source: &'a str) -> impl Iterator<Item = &'a str> {
    std::iter::successors(node.prev_sibling(), |n| n.prev_sibling())
        .take_while(|n| n.kind() == "attribute_item")
        .filter_map(move |attr| attr.named_child(0).map(|inner| text(inner, source)))
}

fn test(name: &str, node: Node<'_>, source: &str, test_file: bool) -> bool {
    super::test_function(name, test_file)
        || attributes(node, source).any(|a| {
            matches!(
                a,
                "Test"
                    | "ParameterizedTest"
                    | "RepeatedTest"
                    | "TestFactory"
                    | "org.junit.Test"
                    | "org.junit.jupiter.api.Test"
                    | "test"
                    | "tokio::test"
                    | "async_std::test"
                    | "rstest"
                    | "rstest::rstest"
                    | "proptest"
            )
        })
}

pub(crate) fn last_segment<'s>(mut node: Node<'_>, source: &'s str) -> Option<&'s str> {
    loop {
        let field = match node.kind() {
            "identifier" | "type_identifier" | "crate" | "self" | "super" => {
                return Some(text(node, source));
            }
            "generic_type" => "type",
            "generic_function" => "function",
            "scoped_type_identifier" | "scoped_identifier" => "name",
            _ => return None,
        };
        node = node.child_by_field_name(field)?;
    }
}

pub(crate) fn doc(node: Node<'_>, source: &str) -> Option<String> {
    let mut line = node.start_position().row;
    let mut lines = Vec::new();
    for sibling in std::iter::successors(node.prev_sibling(), |n| n.prev_sibling()) {
        if sibling.end_position().row + 1 < line {
            break;
        }
        line = sibling.start_position().row;
        let raw = text(sibling, source).trim();
        match sibling.kind() {
            "attribute_item" => continue,
            "line_comment" if raw.starts_with("///") && !raw.starts_with("////") => {
                lines.push(raw[3..].trim().to_owned())
            }
            "block_comment" if lines.is_empty() && raw.starts_with("/**") => {
                lines.extend(
                    raw[3..]
                        .strip_suffix("*/")?
                        .lines()
                        .rev()
                        .map(|s| s.trim().trim_start_matches('*').trim().to_owned()),
                );
                break;
            }
            _ => break,
        }
    }
    lines.reverse();
    static PARAGRAPH_TAG: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)</?(?:p|para)(?:\s[^>]*)?>").unwrap());
    static INLINE_TAG: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\{@(?:code|literal|link)\s+([^}]+)\}").unwrap()
    });
    static XML_TAG: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"<[^>]+>").unwrap());
    let raw = lines.join("\n");
    let paragraphs = PARAGRAPH_TAG.replace_all(&raw, "\n\n");
    let inline = INLINE_TAG.replace_all(&paragraphs, "$1");
    let text = XML_TAG.replace_all(&inline, " ");
    let s = text
        .lines()
        .map(str::trim)
        .skip_while(|s| s.is_empty())
        .take_while(|s| !s.is_empty() && !s.starts_with("@param") && !s.starts_with("@return"))
        .flat_map(|s| s.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ");
    (!s.is_empty()).then(|| s.chars().take(400).collect())
}

fn in_dead_rust_branch(node: Node<'_>, src: &str) -> bool {
    let mut next = node.parent();
    while let Some(parent) = next {
        if parent.kind() == "impl_item" {
            return false;
        }
        if parent.kind() == "if_expression"
            && let (Some(mut condition), Some(body)) = (
                parent.child_by_field_name("condition"),
                parent.child_by_field_name("consequence"),
            )
        {
            while condition.kind() == "parenthesized_expression"
                && let Some(inner) = condition.named_child(0)
            {
                condition = inner;
            }
            if condition.kind() == "boolean_literal"
                && &src[condition.byte_range()] == "false"
                && node.start_byte() >= body.start_byte()
                && node.end_byte() <= body.end_byte()
            {
                return true;
            }
        }
        next = parent.parent();
    }
    false
}

fn walk<'s>(
    node: Node<'_>,
    source: &'s str,
    file: &mut ParsedFile,
    class: &str,
    caller: &str,
    symbols: &mut Symbols,
    locals: &mut Vec<&'s str>,
) {
    let names = &mut symbols.names;
    let mut scope = class;
    let mut owner = caller;
    let identity;
    match node.kind() {
        "struct_item" | "enum_item" | "trait_item" => {
            if let Some(name) = field(node, "name", source) {
                scope = name;
                names.insert(name.to_owned());
                record(file, node, name, "Class");
            }
        }
        "impl_item" => {
            let Some(name) = node
                .child_by_field_name("type")
                .and_then(|ty| last_segment(ty, source))
            else {
                return;
            };
            scope = name;
        }
        "function_item" | "function_signature_item" => {
            if let Some(name) = field(node, "name", source) {
                let is_test = test(name, node, source, symbols.test_file);
                let kind = if is_test { "Test" } else { "Function" };
                let base = qualified(class, name);
                identity = if names.insert(base.clone()) {
                    base
                } else {
                    let parent = (!class.is_empty()).then_some(class);
                    let params = field(node, "parameters", source);
                    let attrs = attributes(node, source).collect::<Vec<_>>().join(",");
                    let modifiers = (!attrs.is_empty()).then_some(attrs);
                    let id = collision_id(
                        base,
                        (
                            kind,
                            name,
                            parent,
                            "rust",
                            params,
                            None::<&str>,
                            modifiers,
                            is_test,
                        ),
                        |key| names.contains(key),
                    );
                    names.insert(id.clone());
                    id
                };
                owner = &identity;
                record(file, node, owner, kind);
            }
        }
        "macro_invocation" | "call_expression" if in_dead_rust_branch(node, source) => return,
        "macro_invocation" => {
            if let Some(name) = field(node, "macro", source) {
                file.calls.push(Call {
                    caller: caller.to_owned(),
                    callee: name.to_owned(),
                    line: node.start_position().row + 1,
                });
            }
        }
        "call_expression" => {
            if let Some(fun) = node.child_by_field_name("function")
                && let Some(target) = direct_target(fun, source, class)
            {
                let mut callee = fun;
                while callee.kind() == "generic_function"
                    && let Some(inner) = callee.child_by_field_name("function")
                {
                    callee = inner;
                }
                let receiver = callee.kind() == "field_expression"
                    && field(callee, "value", source) == Some("self");
                let associated = field(callee, "path", source) == Some("Self");
                if callee.kind() == "identifier"
                    && locals.contains(&target.trim_start_matches("r#"))
                {
                    file.syntax
                        .rust_locals
                        .insert(file.calls.len(), node.start_byte());
                } else if receiver || associated {
                    file.syntax
                        .sites
                        .entry(node.start_position().row + 1)
                        .or_default()
                        .push(Site {
                            caller: caller.into(),
                            raw: target.clone(),
                            target: None,
                            extra: if receiver {
                                serde_json::json!({"receiver":"self"})
                            } else {
                                serde_json::json!({})
                            },
                        });
                }
                file.calls.push(Call {
                    caller: caller.to_owned(),
                    callee: target,
                    line: node.start_position().row + 1,
                });
            }
        }
        _ => {}
    }
    scopes::children(node, source, locals, |child, locals| {
        walk(child, source, file, scope, owner, symbols, locals);
    });
}

#[cfg(test)]
mod tests {
    use crate::parser::parse_file;
    use std::path::Path;

    #[test]
    fn only_scoped_calls_to_colliding_inline_items_use_their_variants() {
        let file = parse_file(
            Path::new("lib.rs"),
            "mod left { pub fn run() {} }
             mod right { pub fn run() {} pub fn only() {} }
             fn root() {
                 right::run();
                 right::only();
                 external::run();
             }",
        )
        .unwrap();
        let calls: Vec<_> = file.calls.iter().map(|call| call.callee.as_str()).collect();
        assert_eq!(calls, ["run", "right::only", "external::run"]);
        let site = file.syntax.site("root", "run", 4).unwrap();
        assert!(site.target.is_none());
        assert_eq!(site.extra["ambiguous_target_count"], 2);
        assert_eq!(site.extra["collision_endpoint"], "run");
    }
}
