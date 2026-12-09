use super::{CONTEXT_LIMIT, Site, contains, is_scope, receiver_at};
use std::collections::{BTreeMap, HashMap, HashSet};
use tree_sitter::Node;

struct Definition<'t> {
    node: Node<'t>,
    value: Node<'t>,
    updates_previous: bool,
}

#[derive(Default)]
struct Scope<'t> {
    definitions: HashMap<&'t str, Vec<Definition<'t>>>,
    inferred: HashSet<usize>,
    spent: usize,
}

fn parents(n: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    std::iter::successors(n.parent(), |n| n.parent())
}

fn flow(n: Node<'_>) -> bool {
    matches!(
        n.kind(),
        "if_statement" | "try_statement" | "while_statement" | "for_statement" | "with_statement"
    )
}

fn definition(node: Node<'_>) -> Option<(Node<'_>, Definition<'_>)> {
    if !matches!(node.kind(), "assignment" | "augmented_assignment") {
        return None;
    }
    let left = node.child_by_field_name("left")?;
    let subscript = left.kind() == "subscript";
    let name = if subscript {
        left.child_by_field_name("value")?
    } else {
        left
    };
    if name.kind() != "identifier" {
        return None;
    }
    Some((
        name,
        Definition {
            node,
            value: node
                .child_by_field_name("type")
                .or_else(|| node.child_by_field_name("right"))?,
            updates_previous: subscript || node.kind() == "augmented_assignment",
        },
    ))
}

fn index<'t>(
    node: Node<'t>,
    source: &'t [u8],
    outer: usize,
    scopes: &mut HashMap<usize, Scope<'t>>,
) {
    let id = if is_scope(node) { node.id() } else { outer };
    if let Some((name, definition)) = definition(node)
        && let Ok(name) = name.utf8_text(source)
    {
        scopes.entry(id).or_default().define(name, definition);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        index(child, source, id, scopes);
    }
}

impl<'t> Scope<'t> {
    fn define(&mut self, name: &'t str, definition: Definition<'t>) {
        self.definitions.entry(name).or_default().push(definition);
    }

    fn query(&mut self, receiver: Node<'t>, source: &'t [u8]) -> bool {
        if self.spent >= CONTEXT_LIMIT {
            return false;
        }
        self.expr(receiver, source);
        true
    }

    fn expr(&mut self, n: Node<'t>, source: &'t [u8]) {
        if self.spent > CONTEXT_LIMIT || !self.inferred.insert(n.id()) {
            return;
        }
        self.spent += 1;
        match n.kind() {
            "identifier" => {
                if let Ok(name) = n.utf8_text(source) {
                    self.lookup(name, n.start_byte(), Some(n), source);
                }
            }
            "call" | "attribute" | "subscript" => {
                let field = match n.kind() {
                    "call" => "function",
                    "attribute" => "object",
                    _ => "value",
                };
                if let Some(child) = n.child_by_field_name(field) {
                    self.expr(child, source);
                }
            }
            "dictionary" | "list" | "set" | "tuple" | "string" | "lambda" => (),
            _ => {
                let mut cursor = n.walk();
                for child in n.named_children(&mut cursor) {
                    self.expr(child, source);
                }
            }
        }
    }

    fn lookup(&mut self, name: &str, before: usize, origin: Option<Node<'t>>, source: &'t [u8]) {
        let Some(defs) = self.definitions.get(name) else {
            return;
        };
        let end = defs.partition_point(|d| d.node.start_byte() < before);
        for i in (0..end).rev() {
            if self.spent > CONTEXT_LIMIT {
                break;
            }
            let d = &self.definitions[name][i];
            let (node, value, previous) = (d.node, d.value, d.updates_previous);
            let reachable = self.reachable(node, origin, source);
            if reachable == Some(false) {
                continue;
            }
            self.spent += 1;
            self.expr(value, source);
            // A subscript write wraps all reaching values of the previous container.
            // Jedi memoizes the RHS expression but revisits the assignment itself
            // on every path; a series of conditional writes can exhaust a scope.
            if previous {
                self.lookup(name, node.start_byte(), None, source);
            }
            if reachable == Some(true) {
                break;
            }
        }
    }

    fn reachable(
        &mut self,
        node: Node<'t>,
        origin: Option<Node<'t>>,
        source: &'t [u8],
    ) -> Option<bool> {
        for f in parents(node)
            .take_while(|n| !is_scope(*n))
            .filter(|n| flow(*n))
        {
            if let Some(at) = origin
                && contains(f, at)
            {
                if f.kind() == "if_statement" {
                    let branch = |loc| {
                        f.child_by_field_name("consequence")
                            .is_some_and(|n| contains(n, loc))
                    };
                    if branch(node) != branch(at) {
                        return Some(false);
                    }
                }
                return Some(true);
            }
            match f.kind() {
                "if_statement" => {
                    let condition = f.child_by_field_name("condition")?;
                    self.expr(condition, source);
                    let truth = match condition.kind() {
                        "true" => true,
                        "false" | "none" => false,
                        _ => return None,
                    };
                    if f.child_by_field_name("consequence")
                        .is_some_and(|n| contains(n, node))
                        != truth
                    {
                        return Some(false);
                    }
                }
                "try_statement" | "while_statement" => return None,
                _ => (),
            }
        }
        Some(true)
    }
}

pub(super) fn unavailable(
    root: Node<'_>,
    source: &[u8],
    sites: &BTreeMap<usize, Site>,
) -> HashSet<usize> {
    let mut scopes = HashMap::new();
    index(root, source, root.id(), &mut scopes);
    let mut blocked = HashSet::new();
    for &offset in sites.keys() {
        let Some(receiver) = receiver_at(root, offset) else {
            continue;
        };
        let Some(context) = parents(receiver).find(|n| is_scope(*n)) else {
            continue;
        };
        let state = scopes.entry(context.id()).or_default();
        if !state.query(receiver, source) {
            blocked.insert(offset);
        }
    }
    blocked
}
