use super::{children, field, first, receivers, text};
use crate::model::go::Origin;
use std::{collections::HashMap, ops::Range};
use tree_sitter::Node;

struct Local {
    range: Range<usize>,
    origin: Option<Origin>,
}

#[derive(Default)]
pub(super) struct Bindings<'s> {
    names: HashMap<&'s str, Vec<Local>>,
    receiver: Option<(&'s str, usize)>,
}

impl<'s> Bindings<'s> {
    pub(super) fn receiver(&self, name: &str) -> bool {
        self.receiver.is_some_and(|(receiver, _)| receiver == name)
    }

    fn bind(&mut self, n: Node<'_>, field: &str, range: Range<usize>, s: &'s str) {
        let origin = receivers::binding(n, s);
        let mut insert = |id: Node<'_>| {
            if matches!(id.kind(), "identifier" | "type_identifier") {
                let name = text(id, s);
                // A short redeclaration in the receiver's own block reuses its binding.
                if n.kind() == "short_var_declaration" && self.receiver == Some((name, range.end)) {
                    return;
                }
                self.names.entry(name).or_default().push(Local {
                    range: range.clone(),
                    origin: origin.clone(),
                });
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
                        self.names.entry(text(arg, s)).or_default().push(Local {
                            range: body.byte_range(),
                            origin: None,
                        });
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
        self.local(name, offset).is_some()
    }

    pub(super) fn origin(&mut self, name: &str, offset: usize) -> Option<Origin> {
        self.local(name, offset)?.origin.clone()
    }

    fn local(&mut self, name: &str, offset: usize) -> Option<&Local> {
        let ranges = self.names.get_mut(name)?;
        // Calls are visited in byte order.
        while ranges.last().is_some_and(|range| range.range.end <= offset) {
            ranges.pop();
        }
        ranges.iter().rev().find(|r| r.range.contains(&offset))
    }
}
