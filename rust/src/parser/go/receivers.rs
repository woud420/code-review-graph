use super::{base, first, text};
use crate::model::go::Origin;
use tree_sitter::Node;

fn single(list: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = list.walk();
    let mut items = list
        .named_children(&mut cursor)
        .filter(|n| n.kind() != "comment");
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

pub(super) fn result(function: Node<'_>, s: &str) -> Option<String> {
    let result = function.child_by_field_name("result")?;
    let ty = if result.kind() == "parameter_list" {
        let item = single(result)?;
        if item
            .children_by_field_name("name", &mut item.walk())
            .count()
            > 1
        {
            return None;
        }
        item.child_by_field_name("type")?
    } else {
        result
    };
    base(ty, s).map(str::to_owned)
}

pub(super) fn binding(node: Node<'_>, s: &str) -> Option<Origin> {
    if !matches!(
        node.kind(),
        "parameter_declaration" | "short_var_declaration" | "var_spec"
    ) {
        return None;
    }
    if let Some(ty) = node.child_by_field_name("type") {
        return Some(Origin::Typed(base(ty, s)?.to_owned()));
    }
    let values = if node.kind() == "short_var_declaration" {
        single(node.child_by_field_name("left")?)?;
        node.child_by_field_name("right")?
    } else {
        if node
            .children_by_field_name("name", &mut node.walk())
            .count()
            != 1
        {
            return None;
        }
        node.child_by_field_name("value")?
    };
    expression(single(values)?, s)
}

pub(super) fn expression(mut node: Node<'_>, s: &str) -> Option<Origin> {
    while matches!(node.kind(), "parenthesized_expression" | "unary_expression") {
        node = first(node)?;
    }
    match node.kind() {
        "composite_literal" => Some(Origin::Typed(
            base(node.child_by_field_name("type")?, s)?.to_owned(),
        )),
        "call_expression" => {
            let fun = node.child_by_field_name("function")?;
            let name = text(fun, s);
            if name == "new" {
                let ty = single(node.child_by_field_name("arguments")?)?;
                return Some(Origin::Typed(base(ty, s)?.to_owned()));
            }
            matches!(fun.kind(), "identifier" | "selector_expression")
                .then(|| Origin::Returned(name.into()))
        }
        _ => None,
    }
}
