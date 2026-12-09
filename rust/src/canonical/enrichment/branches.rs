use super::{contains, is_scope};
use std::collections::HashMap;
use tree_sitter::Node;

/// The reference looks up local assignments at the point of use. A definition
/// in a separate flow scope is visible only if the scope can be reached.
pub(super) struct Bindings<'tree, 'src> {
    source: &'src [u8],
    locals: HashMap<(usize, &'src str), Vec<Definition<'tree>>>,
}

#[derive(Copy, Clone)]
struct Definition<'tree> {
    statement: Node<'tree>,
    name: Node<'tree>,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Value {
    NoInference,
    None,
    EmptyDict,
    Object,
    NonNone,
    Unknown,
}

impl Value {
    fn union(self, other: Self) -> Self {
        if self == Self::NoInference {
            other
        } else if self == other || other == Self::NoInference {
            self
        } else {
            Self::Unknown
        }
    }
}

impl<'tree, 'src> Bindings<'tree, 'src> {
    pub(super) fn new(tree: Node<'tree>, source: &'src [u8]) -> Self {
        let mut bindings = Self {
            source,
            locals: HashMap::new(),
        };
        bindings.collect(tree, tree.id());
        bindings
    }

    fn text(&self, node: Node<'_>) -> &'src str {
        node.utf8_text(self.source).unwrap_or("")
    }

    fn collect(&mut self, node: Node<'tree>, enclosing: usize) {
        let enclosing = if is_scope(node) { node.id() } else { enclosing };
        let local = match node.kind() {
            "assignment" | "augmented_assignment" | "for_statement" => {
                node.child_by_field_name("left")
            }
            "typed_parameter" | "typed_default_parameter" => node.named_child(0),
            "named_expression" => node.child_by_field_name("name"),
            "as_pattern" => node.child_by_field_name("alias"),
            _ => None,
        };
        if let Some(name) = local {
            self.record(enclosing, node, name);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.collect(child, enclosing);
        }
    }

    fn record(&mut self, enclosing: usize, statement: Node<'tree>, name: Node<'tree>) {
        if name.kind() == "identifier" {
            self.locals
                .entry((enclosing, self.text(name)))
                .or_default()
                .push(Definition { statement, name });
        } else if matches!(
            name.kind(),
            "tuple_pattern"
                | "list_pattern"
                | "pattern_list"
                | "list_splat_pattern"
                | "as_pattern_target"
        ) {
            let mut cursor = name.walk();
            for child in name.named_children(&mut cursor) {
                self.record(enclosing, statement, child);
            }
        }
    }

    fn lookup(&self, node: Node<'tree>) -> Option<Lookup<'_, 'tree, 'src>> {
        let function = std::iter::successors(node.parent(), |n| n.parent())
            .find(|&n| is_scope(n))?
            .id();
        Some(Lookup {
            bindings: self,
            function,
            rejected: false,
            // Retain the analyzer result when a large reaching-definition graph cannot be proved.
            remaining: 256,
        })
    }

    pub(super) fn rejects_definition(&self, definition: Node<'tree>, origin: Node<'tree>) -> bool {
        self.lookup(definition).is_some_and(|mut evaluation| {
            evaluation.reachable(definition, origin) == Some(false) && evaluation.remaining > 0
        })
    }

    pub(super) fn blocks_receiver(&self, receiver: Node<'tree>) -> bool {
        let Some(mut evaluation) = self.lookup(receiver) else {
            return false;
        };
        let function = evaluation.function;
        let Some(definitions) = self.locals.get(&(function, self.text(receiver))) else {
            return false;
        };
        // Only invalidate a callable receiver if it has a visible None fallback
        // and all assignments supplying a different value fail reachability.
        if !definitions.iter().any(|n| {
            n.name.start_byte() < receiver.start_byte()
                && n.statement
                    .child_by_field_name("right")
                    .is_some_and(|rhs| rhs.kind() == "none")
        }) {
            return false;
        }
        let value = evaluation.value(receiver);
        value == Value::None && evaluation.rejected && evaluation.remaining > 0
    }
}

struct Lookup<'map, 'tree, 'src> {
    bindings: &'map Bindings<'tree, 'src>,
    function: usize,
    rejected: bool,
    remaining: usize,
}

impl<'tree> Lookup<'_, 'tree, '_> {
    fn value(&mut self, expr: Node<'tree>) -> Value {
        use Value::*;
        if self.remaining == 0 {
            return Unknown;
        }
        self.remaining -= 1;
        match expr.kind() {
            "identifier" => self.local(expr),
            "none" => None,
            "integer" | "float" | "string" | "true" | "false" => NonNone,
            "dictionary" if expr.named_child_count() == 0 => EmptyDict,
            "parenthesized_expression" => expr.named_child(0).map_or(Unknown, |n| self.value(n)),
            "conditional_expression" if expr.named_child_count() == 3 => self
                .value(expr.named_child(0).unwrap())
                .union(self.value(expr.named_child(2).unwrap())),
            "boolean_operator"
                if expr
                    .child_by_field_name("operator")
                    .is_some_and(|op| op.kind() == "or") =>
            {
                let left = expr
                    .child_by_field_name("left")
                    .map_or(Unknown, |n| self.value(n));
                if matches!(left, NoInference | None | EmptyDict) {
                    expr.child_by_field_name("right")
                        .map_or(Unknown, |n| self.value(n))
                } else {
                    Unknown
                }
            }
            "call" => {
                let Some(attr) = expr
                    .child_by_field_name("function")
                    .filter(|n| n.kind() == "attribute")
                else {
                    return Unknown;
                };
                let Some(name) = attr.child_by_field_name("attribute") else {
                    return Unknown;
                };
                if self.bindings.text(name) != "get" {
                    return Unknown;
                }
                match attr
                    .child_by_field_name("object")
                    .map_or(Unknown, |n| self.value(n))
                {
                    EmptyDict => expr
                        .child_by_field_name("arguments")
                        .and_then(|n| n.named_child(1))
                        .map_or(None, |n| self.value(n)),
                    NoInference | Object | None => NoInference,
                    _ => Unknown,
                }
            }
            "subscript" => match expr
                .child_by_field_name("value")
                .map_or(Unknown, |n| self.value(n))
            {
                NoInference | None => NoInference,
                _ => Unknown,
            },
            _ => Unknown,
        }
    }

    fn local(&mut self, name: Node<'tree>) -> Value {
        let Some(defs) = self
            .bindings
            .locals
            .get(&(self.function, self.bindings.text(name)))
        else {
            return Value::Unknown;
        };
        let mut values = Value::NoInference;
        for &Definition {
            statement: definition,
            name: bound,
        } in defs.iter().rev().filter(|n| {
            n.name.end_byte() <= name.start_byte()
                && !(n.statement.kind() == "assignment" && contains(n.statement, name))
        }) {
            let reachable = self.reachable(bound, name);
            if reachable == Some(false) {
                self.rejected = true;
                continue;
            }
            let value = if let Some(annotation) = definition.child_by_field_name("type") {
                if self.bindings.text(annotation) == "object" {
                    Value::Object
                } else {
                    Value::Unknown
                }
            } else if definition.kind() == "assignment"
                && definition.child_by_field_name("left") == Some(bound)
            {
                definition
                    .child_by_field_name("right")
                    .map_or(Value::Unknown, |rhs| self.value(rhs))
            } else {
                Value::Unknown
            };
            values = values.union(value);
            if reachable == Some(true) || values == Value::Unknown {
                break;
            }
        }
        values
    }

    fn reachable(&mut self, def: Node<'tree>, origin: Node<'tree>) -> Option<bool> {
        let mut first = true;
        for flow in
            std::iter::successors(def.parent(), |n| n.parent()).take_while(|&n| !is_scope(n))
        {
            match flow.kind() {
                "if_statement" | "with_statement" | "for_statement" | "while_statement"
                | "try_statement" => {}
                _ => continue,
            }
            if first && contains(flow, origin) {
                if flow.kind() == "if_statement"
                    && let Some(body) = flow.child_by_field_name("consequence")
                    && contains(body, def) != contains(body, origin)
                {
                    return Some(false);
                }
                return Some(true);
            }
            first = false;
            match flow.kind() {
                "try_statement" | "while_statement" => return None,
                "if_statement" => {
                    let body = flow.child_by_field_name("consequence")?;
                    if !contains(body, def) {
                        return None;
                    }
                    match self.truth(flow.child_by_field_name("condition")?) {
                        Some(true) => {}
                        other => return other,
                    }
                }
                _ => {}
            }
        }
        Some(true)
    }

    fn truth(&mut self, expr: Node<'tree>) -> Option<bool> {
        match expr.kind() {
            "true" => Some(true),
            "false" | "none" => Some(false),
            "comparison_operator" if expr.named_child_count() == 2 => {
                let left = expr.named_child(0)?;
                let right = expr.named_child(1)?;
                let operand = if right.kind() == "none" {
                    left
                } else if left.kind() == "none" {
                    right
                } else {
                    return None;
                };
                let is_none = match self.value(operand) {
                    Value::None => true,
                    Value::EmptyDict | Value::Object | Value::NonNone => false,
                    Value::Unknown | Value::NoInference => return None,
                };
                match expr.child_by_field_name("operators")?.kind() {
                    "is" => Some(is_none),
                    "is not" => Some(!is_none),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}
