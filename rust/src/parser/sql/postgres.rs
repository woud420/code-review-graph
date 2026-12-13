use super::{LazyLock, Regex};
use std::collections::BTreeMap;
use tree_sitter::Node;

// The grammar recovers some procedures as ERROR nodes, but still emits CREATE,
// AS and dollar_quote tokens. Only a semicolon outside the body ends the DDL.
pub(super) fn procedure_spans(root: Node<'_>, source: &str) -> BTreeMap<usize, usize> {
    let mut spans = BTreeMap::new();
    if !source.contains('$') || !super::pattern!(r"(?i)\bprocedure\b").is_match(source) {
        return spans;
    }
    let mut cursor = root.walk();
    let mut create = None;
    let mut after_as = None;
    let mut body_end = 0;
    loop {
        let node = cursor.node();
        if node.end_byte() > body_end && cursor.goto_first_child() {
            continue;
        }
        if node.start_byte() >= body_end && !node.is_missing() {
            match node.kind() {
                "keyword_create" => {
                    create = Some(node.start_byte());
                    after_as = None;
                }
                "keyword_as" => after_as = Some(node.end_byte()),
                "dollar_quote"
                    if create.is_some()
                        && after_as.is_some_and(|end| {
                            source[end..node.start_byte()].trim().is_empty()
                        }) =>
                {
                    let delimiter = &source[node.byte_range()];
                    let start = node.end_byte();
                    if let Some(offset) = source[start..].find(delimiter) {
                        body_end = start + offset + delimiter.len();
                        spans.insert(create.unwrap(), body_end);
                    }
                    after_as = None;
                }
                ";" => {
                    if let Some(start) = create.take()
                        && let Some(end) = spans.get_mut(&start)
                    {
                        *end = node.end_byte();
                    }
                    after_as = None;
                }
                _ => {}
            }
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return spans;
            }
        }
    }
}
