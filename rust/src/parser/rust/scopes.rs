use super::text;
use tree_sitter::Node;

fn bind<'s>(node: Node<'_>, source: &'s str, locals: &mut Vec<&'s str>) {
    match node.kind() {
        "identifier" | "shorthand_field_identifier" => {
            locals.push(text(node, source).trim_start_matches("r#"))
        }
        "parameter" | "field_pattern" => {
            if let Some(binding) = node
                .child_by_field_name("pattern")
                .or_else(|| node.child_by_field_name("name"))
            {
                bind(binding, source, locals);
            }
        }
        "parameters"
        | "closure_parameters"
        | "tuple_pattern"
        | "slice_pattern"
        | "reference_pattern"
        | "ref_pattern"
        | "mut_pattern"
        | "captured_pattern"
        | "or_pattern"
        | "struct_pattern"
        | "tuple_struct_pattern"
        | "match_pattern" => {
            let ty = node.child_by_field_name("type");
            let guard = node.child_by_field_name("condition");
            for part in node.named_children(&mut node.walk()) {
                if Some(part) != ty && Some(part) != guard {
                    bind(part, source, locals);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn children<'s, 't>(
    node: Node<'t>,
    source: &'s str,
    outer: &mut Vec<&'s str>,
    mut visit: impl FnMut(Node<'t>, &mut Vec<&'s str>),
) {
    let kind = node.kind();
    // Nested items cannot capture the enclosing function's locals, but closures can.
    let mut fresh = Vec::new();
    let locals = match kind {
        "function_item" | "const_item" | "static_item" => &mut fresh,
        _ => outer,
    };
    let depth = locals.len();
    if kind == "match_arm"
        && let Some(pattern) = node.child_by_field_name("pattern")
    {
        bind(pattern, source, locals);
    }
    for child in node.named_children(&mut node.walk()) {
        match kind {
            "function_item" | "closure_expression" | "for_expression"
                if Some(child) == node.child_by_field_name("body") =>
            {
                let key = if kind == "for_expression" {
                    "pattern"
                } else {
                    "parameters"
                };
                if let Some(pattern) = node.child_by_field_name(key) {
                    bind(pattern, source, locals);
                }
            }
            "if_expression" if child.kind() == "else_clause" => locals.truncate(depth),
            _ => {}
        }
        visit(child, locals);
        // A let binding starts after its initializer and any diverging else block.
        if matches!(child.kind(), "let_declaration" | "let_condition")
            && let Some(pattern) = child.child_by_field_name("pattern")
        {
            bind(pattern, source, locals);
        }
    }
    // Chained let conditions also bind in the then/loop body or guarded arm.
    if !matches!(kind, "let_chain" | "match_pattern") {
        locals.truncate(depth);
    }
}
