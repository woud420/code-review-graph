use super::{children, field, first, text};
use std::{collections::HashMap, ops::Range};
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct Bindings<'s> {
    names: HashMap<&'s str, Vec<Range<usize>>>,
    receiver: Option<(&'s str, usize)>,
}

impl<'s> Bindings<'s> {
    pub(super) fn receiver(&self, name: &str) -> bool {
        self.receiver.is_some_and(|(receiver, _)| receiver == name)
    }

    fn bind(&mut self, n: Node<'_>, field: &str, range: Range<usize>, s: &'s str) {
        let mut insert = |id: Node<'_>| {
            if matches!(id.kind(), "identifier" | "type_identifier") {
                let name = text(id, s);
                // A short redeclaration in the receiver's own block reuses its binding.
                if n.kind() == "short_var_declaration" && self.receiver == Some((name, range.end)) {
                    return;
                }
                self.names.entry(name).or_default().push(range.clone());
            }
        };
        for item in n.children_by_field_name(field, &mut n.walk()) {
            if item.kind() == "expression_list" {
                children(item).into_iter().for_each(&mut insert);
            } else {
                insert(item);
            }
        }
    }

    pub(super) fn signature(&mut self, n: Node<'_>, body: Node<'_>, s: &'s str) {
        for key in ["parameters", "result", "type_parameters"] {
            if let Some(list) = n.child_by_field_name(key) {
                for param in children(list) {
                    self.bind(param, "name", body.byte_range(), s);
                }
            }
        }
        if let Some(receiver) = n.child_by_field_name("receiver") {
            self.receiver = first(receiver)
                .and_then(|p| field(p, "name", s))
                .map(|name| (name, body.end_byte()));
            // Generic method receivers declare type parameters in their type arguments.
            let mut stack = vec![receiver];
            while let Some(part) = stack.pop() {
                if part.kind() == "type_arguments" {
                    for arg in children(part) {
                        self.names
                            .entry(text(arg, s))
                            .or_default()
                            .push(body.byte_range());
                    }
                } else {
                    stack.extend(children(part));
                }
            }
        }
    }

    pub(super) fn visit<'t>(&mut self, n: Node<'t>, scope: Node<'t>, s: &'s str) -> Node<'t> {
        match n.kind() {
            "block"
            | "communication_case"
            | "default_case"
            | "expression_case"
            | "type_case"
            | "if_statement"
            | "for_statement"
            | "expression_switch_statement"
            | "type_switch_statement" => return n,
            "func_literal" => {
                if let Some(body) = n.child_by_field_name("body") {
                    self.signature(n, body, s);
                }
            }
            "statement_list" if matches!(scope.kind(), "type_case" | "default_case") => {
                if let Some(switch) = scope
                    .parent()
                    .filter(|parent| parent.kind() == "type_switch_statement")
                {
                    self.bind(switch, "alias", n.byte_range(), s);
                }
            }
            "const_spec" | "var_spec" => self.bind(n, "name", n.end_byte()..scope.end_byte(), s),
            "type_declaration" => {
                for spec in children(n) {
                    self.bind(spec, "name", spec.start_byte()..scope.end_byte(), s);
                }
            }
            "short_var_declaration" => self.bind(n, "left", n.end_byte()..scope.end_byte(), s),
            "range_clause" | "receive_statement"
                if n.children(&mut n.walk()).any(|c| c.kind() == ":=") =>
            {
                self.bind(n, "left", n.end_byte()..scope.end_byte(), s);
            }
            _ => {}
        }
        scope
    }

    pub(super) fn shadows(&mut self, name: &str, offset: usize) -> bool {
        let Some(ranges) = self.names.get_mut(name) else {
            return false;
        };
        // Calls are visited in byte order.
        while ranges.last().is_some_and(|range| range.end <= offset) {
            ranges.pop();
        }
        ranges.iter().rev().any(|r| r.contains(&offset))
    }
}
