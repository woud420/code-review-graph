use super::{children, function_value};
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Local {
    Callback,
    Constructor,
    Value,
}

pub(super) type Scopes<'s> = HashMap<usize, HashMap<&'s str, Local>>;

pub(super) fn local_binding<'s>(
    node: Node<'_>,
    name: &str,
    source: &'s str,
    scopes: &mut Scopes<'s>,
) -> Option<Local> {
    for scope in std::iter::successors(node.parent(), |n| n.parent()) {
        let params = scope
            .child_by_field_name("parameters")
            .or_else(|| scope.child_by_field_name("parameter"));
        if !matches!(
            scope.kind(),
            "statement_block" | "for_in_statement" | "for_statement"
        ) && params.is_none()
        {
            continue;
        }
        let bindings = scopes.entry(scope.id()).or_insert_with(|| {
            let mut names = HashMap::new();
            if let Some(params) = params {
                bindings_in(params, source, &mut names);
            } else if scope.kind() == "for_in_statement" {
                if let Some(left) = scope.child_by_field_name("left") {
                    bindings_in(left, source, &mut names);
                }
            } else {
                for declaration in children(scope) {
                    if matches!(
                        declaration.kind(),
                        "class_declaration" | "function_declaration"
                    ) && let Some(id) = declaration.child_by_field_name("name")
                    {
                        names.insert(&source[id.byte_range()], Local::Constructor);
                    }
                    if !matches!(
                        declaration.kind(),
                        "lexical_declaration" | "variable_declaration"
                    ) {
                        continue;
                    }
                    for value in children(declaration) {
                        let Some(binding) = value.child_by_field_name("name") else {
                            continue;
                        };
                        if binding.kind() == "identifier"
                            && value
                                .child_by_field_name("value")
                                .is_some_and(function_value)
                        {
                            names.insert(&source[binding.byte_range()], Local::Callback);
                        } else {
                            bindings_in(binding, source, &mut names);
                        }
                    }
                }
            }
            names
        });
        if let Some(&local) = bindings.get(name) {
            return Some(local);
        }
    }
    None
}

fn bindings_in<'s>(node: Node<'_>, source: &'s str, names: &mut HashMap<&'s str, Local>) {
    let mut stack = vec![node];
    while let Some(pattern) = stack.pop() {
        match pattern.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                names.insert(&source[pattern.byte_range()], Local::Value);
            }
            "formal_parameters" | "object_pattern" | "array_pattern" | "rest_pattern" => {
                stack.extend(children(pattern))
            }
            "required_parameter" | "optional_parameter" => {
                stack.extend(pattern.child_by_field_name("pattern"))
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                stack.extend(pattern.child_by_field_name("left"))
            }
            "pair_pattern" => stack.extend(pattern.child_by_field_name("value")),
            _ => {}
        }
    }
}

pub(super) fn parameter_type<'s>(
    node: Node<'_>,
    receiver: &str,
    source: &'s str,
) -> Option<&'s str> {
    let mut cursor = node.parent();
    while let Some(scope) = cursor {
        if scope
            .child_by_field_name("parameter")
            .is_some_and(|id| &source[id.byte_range()] == receiver)
        {
            return None;
        }
        if let Some(params) = scope.child_by_field_name("parameters") {
            for param in children(params) {
                if param.kind() == "identifier" && &source[param.byte_range()] == receiver {
                    return None;
                }
                if param
                    .child_by_field_name("pattern")
                    .is_some_and(|id| &source[id.byte_range()] == receiver)
                {
                    let ty = param.child_by_field_name("type")?.named_child(0)?;
                    return (ty.kind() == "type_identifier").then(|| &source[ty.byte_range()]);
                }
            }
        }
        cursor = scope.parent();
    }
    None
}

pub(super) fn jsx_prop<'s>(node: Node<'_>, source: &'s str, scopes: &mut Scopes<'s>) -> bool {
    node.kind() == "identifier"
        && node.parent().is_some_and(|expr| {
            expr.kind() == "jsx_expression"
                && expr
                    .parent()
                    .is_some_and(|attr| attr.kind() == "jsx_attribute")
        })
        && local_binding(node, &source[node.byte_range()], source, scopes) != Some(Local::Value)
}
