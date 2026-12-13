use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct Guards(HashMap<usize, Names>);

#[derive(Clone, Default)]
struct Names {
    flags: HashSet<String>,
    modules: HashSet<String>,
}

fn text<'s>(node: Node<'_>, source: &'s str) -> &'s str {
    &source[node.byte_range()]
}

fn scope(node: Node<'_>) -> Option<Node<'_>> {
    std::iter::successors(node.parent(), Node::parent).find(|n| {
        matches!(
            n.kind(),
            "module" | "class_definition" | "function_definition"
        )
    })
}

impl Guards {
    fn names(&mut self, node: Node<'_>, source: &str) -> &Names {
        if !self.0.contains_key(&node.id()) {
            let mut names = scope(node)
                .map(|outer| self.names(outer, source).clone())
                .unwrap_or_default();
            names.apply_scope(node, source);
            self.0.insert(node.id(), names);
        }
        &self.0[&node.id()]
    }

    pub(super) fn unreachable(&mut self, branch: Node<'_>, child: Node<'_>, source: &str) -> bool {
        let Some(owner) = scope(branch) else {
            return false;
        };
        let names = self.names(owner, source);
        let test = |n: Node<'_>| names.truth(n.child_by_field_name("condition")?, source);
        if branch.child_by_field_name("consequence") == Some(child) {
            return test(branch) == Some(false);
        }
        // Tree-sitter represents elif clauses as siblings of the final else.
        test(branch) == Some(true)
            || branch
                .named_children(&mut branch.walk())
                .take_while(|n| *n != child)
                .any(|n| n.kind() == "elif_clause" && test(n) == Some(true))
    }
}

impl Names {
    fn apply_scope(&mut self, scope: Node<'_>, source: &str) {
        let module = scope.kind() == "module";
        let mut shadowed = HashSet::new();
        let mut pending = vec![scope.child_by_field_name("body").unwrap_or(scope)];
        if let Some(params) = scope.child_by_field_name("parameters") {
            for param in params.named_children(&mut params.walk()) {
                let target = param.child_by_field_name("name").unwrap_or(param);
                bindings(target, source, &mut shadowed);
            }
        }
        while let Some(node) = pending.pop() {
            match node.kind() {
                "import_statement" | "import_from_statement" => {
                    let top = node.parent() == Some(scope) && module;
                    let from = node
                        .child_by_field_name("module_name")
                        .map(|n| text(n, source));
                    for alias in node.children_by_field_name("name", &mut node.walk()) {
                        let name = text(alias.child_by_field_name("name").unwrap_or(alias), source);
                        let bound = alias
                            .child_by_field_name("alias")
                            .map(|n| text(n, source))
                            .unwrap_or_else(|| name.split('.').next().unwrap_or(name));
                        match (top, from, name) {
                            (true, None, "typing") => {
                                self.modules.insert(bound.to_owned());
                            }
                            (true, Some("typing"), "TYPE_CHECKING") => {
                                self.flags.insert(bound.to_owned());
                            }
                            _ => {
                                shadowed.insert(bound);
                            }
                        }
                    }
                    continue;
                }
                "function_definition" | "class_definition" => {
                    if let Some(n) = node.child_by_field_name("name") {
                        shadowed.insert(text(n, source));
                    }
                    continue;
                }
                "lambda" => continue,
                "assignment" | "augmented_assignment" | "for_statement" | "for_in_clause" => {
                    if let Some(left) = node.child_by_field_name("left") {
                        bindings(left, source, &mut shadowed);
                    }
                }
                "named_expression" | "as_pattern" => {
                    if let Some(target) = node
                        .child_by_field_name("name")
                        .or_else(|| node.child_by_field_name("alias"))
                    {
                        bindings(target, source, &mut shadowed);
                    }
                }
                "delete_statement" | "global_statement" => bindings(node, source, &mut shadowed),
                _ => {}
            }
            pending.extend(node.named_children(&mut node.walk()));
        }
        self.flags.retain(|s| !shadowed.contains(s.as_str()));
        self.modules.retain(|s| !shadowed.contains(s.as_str()));
        // Upstream also treats the conventional module-level spelling as a static guard.
        if module {
            self.flags.insert("TYPE_CHECKING".into());
        }
    }

    fn truth(&self, node: Node<'_>, source: &str) -> Option<bool> {
        match node.kind() {
            "true" => Some(true),
            "false" => Some(false),
            "integer" => {
                let raw = text(node, source);
                if raw.ends_with(['j', 'J']) {
                    return None;
                }
                let digits = match raw.as_bytes() {
                    [b'0', b'x' | b'X' | b'b' | b'B' | b'o' | b'O', ..] => &raw[2..],
                    _ => raw,
                };
                Some(digits.bytes().any(|c| c != b'0' && c != b'_'))
            }
            "identifier" if self.flags.contains(text(node, source)) => Some(false),
            "attribute" => {
                let mut receiver = node.child_by_field_name("object")?;
                while receiver.kind() == "parenthesized_expression" {
                    receiver = receiver.named_child(0)?;
                }
                let attribute = text(node.child_by_field_name("attribute")?, source);
                (attribute == "TYPE_CHECKING" && self.modules.contains(text(receiver, source)))
                    .then_some(false)
            }
            "parenthesized_expression" => self.truth(node.named_child(0)?, source),
            "not_operator" => Some(!self.truth(node.child_by_field_name("argument")?, source)?),
            "boolean_operator" => {
                let left = self.truth(node.child_by_field_name("left")?, source);
                let right = self.truth(node.child_by_field_name("right")?, source);
                let decisive = text(node.child_by_field_name("operator")?, source) == "or";
                if left == Some(decisive) || right == Some(decisive) {
                    Some(decisive)
                } else {
                    left.and(right)
                }
            }
            _ => None,
        }
    }
}

fn bindings<'s>(target: Node<'_>, source: &'s str, out: &mut HashSet<&'s str>) {
    match target.kind() {
        "identifier" => {
            out.insert(text(target, source));
        }
        "attribute" | "subscript" | "type" => {}
        _ => {
            for child in target.named_children(&mut target.walk()) {
                bindings(child, source, out);
            }
        }
    }
}
