use super::{field, text};
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Default)]
struct Scope {
    parent: Option<usize>,
    bindings: HashMap<String, Option<usize>>,
}

#[derive(Default)]
pub(super) struct Scopes(HashMap<usize, Scope>);

impl Scopes {
    pub(super) fn visit(
        &mut self,
        node: Node<'_>,
        parent: Option<Node<'_>>,
        owner: Option<usize>,
        source: &str,
    ) {
        if node.kind() == "function_definition" {
            let line = node.start_position().row + 1;
            self.0.entry(line).or_default().parent = owner;
            if let Some(parent) = owner
                && let Some(name) = field(node, "name", source)
            {
                self.0
                    .entry(parent)
                    .or_default()
                    .bindings
                    .entry(name.into())
                    .and_modify(|binding| *binding = None)
                    .or_insert(Some(line));
            }
            return;
        }
        let variable = match node.kind() {
            "assignment" | "augmented_assignment" | "for_statement" => {
                node.child_by_field_name("left")
            }
            "identifier" if parent.is_some_and(|p| p.kind() == "parameters") => Some(node),
            "typed_parameter" | "typed_default_parameter" | "default_parameter" => node
                .child_by_field_name("name")
                .or_else(|| node.named_child(0)),
            _ => None,
        };
        if let Some(variable) = variable.filter(|v| v.kind() == "identifier")
            && let Some(scope) = owner.and_then(|owner| self.0.get_mut(&owner))
        {
            scope.bindings.insert(text(variable, source).into(), None);
        }
    }

    // None means module lookup is still possible. A shadowed local stops the search.
    pub(super) fn nested(&self, mut owner: usize, name: &str) -> Option<Option<usize>> {
        loop {
            let scope = self.0.get(&owner)?;
            if let Some(binding) = scope.bindings.get(name) {
                return Some(*binding);
            }
            owner = scope.parent?;
        }
    }
}

pub(super) fn value_position<'tree>(
    mut node: Node<'tree>,
    mut parent: Option<Node<'tree>>,
) -> bool {
    while let Some(p) = parent {
        match p.kind() {
            "argument_list" | "list" => return true,
            "pair" | "keyword_argument" => return p.child_by_field_name("value") == Some(node),
            "assignment" | "augmented_assignment" => {
                return p.child_by_field_name("right") == Some(node)
                    && p.child_by_field_name("left")
                        .is_some_and(|l| matches!(l.kind(), "attribute" | "subscript"));
            }
            "parenthesized_expression" => {}
            "conditional_expression" if p.named_child(1) != Some(node) => {}
            _ => return false,
        }
        node = p;
        parent = p.parent();
    }
    false
}
