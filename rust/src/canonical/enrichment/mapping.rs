mod annotations;
use super::{CONTEXT_LIMIT, Site, branches, contains, receiver_at};
use std::collections::{BTreeMap, HashMap, HashSet};
use tree_sitter::Node;

#[derive(Clone, Copy)]
struct Binding<'a> {
    left: Node<'a>,
    value: Option<Node<'a>>,
    annotation: Option<Node<'a>>,
    block: Option<Node<'a>>,
    scope: usize,
    class: usize,
    parameter: bool,
}

fn children(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    (0..node.named_child_count()).filter_map(move |i| node.named_child(i as u32))
}
fn text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    node.utf8_text(source).unwrap_or_default()
}
fn owner<'a>(mut node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    loop {
        if node.kind() == kind {
            return Some(node);
        }
        node = node.parent()?;
    }
}

struct Bindings<'a, 's> {
    source: &'s [u8],
    imports: annotations::Imports<'s>,
    locals: HashMap<(usize, &'s str), Vec<Binding<'a>>>,
    fields: HashMap<(usize, &'s str), Vec<Binding<'a>>>,
}

impl<'a, 's> Bindings<'a, 's> {
    fn collect(
        &mut self,
        node: Node<'a>,
        mut scope: usize,
        mut class: usize,
        mut block: Option<Node<'a>>,
    ) {
        match node.kind() {
            "import_statement" | "import_from_statement" => {
                self.imports.import(node, scope, self.source)
            }
            "function_definition" | "class_definition" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.imports.bind(scope, text(name, self.source));
                }
            }
            _ => {}
        }
        match node.kind() {
            "function_definition" | "lambda" => {
                scope = node.id();
                block = None;
            }
            "class_definition" => {
                class = node.id();
                scope = class;
                block = None;
            }
            "block" => {
                block = Some(node);
            }
            "assignment" | "for_statement" | "typed_parameter" | "typed_default_parameter" => {
                let parameter = node.kind().contains("parameter");
                if let Some(left) = node
                    .child_by_field_name("left")
                    .or_else(|| parameter.then(|| node.named_child(0)).flatten())
                {
                    let mut b = Binding {
                        left,
                        value: node.child_by_field_name("right"),
                        annotation: node.child_by_field_name("type"),
                        block,
                        scope,
                        class,
                        parameter,
                    };
                    if node.kind() == "for_statement" {
                        b.block = node.child_by_field_name("body");
                    }
                    self.bind(left, b);
                }
            }
            _ => {}
        }
        for child in children(node) {
            self.collect(child, scope, class, block);
        }
    }
    fn bind(&mut self, left: Node<'a>, b: Binding<'a>) {
        match left.kind() {
            "identifier" => {
                self.imports.bind(b.scope, text(left, self.source));
                self.locals
                    .entry((b.scope, text(left, self.source)))
                    .or_default()
                    .push(b);
            }
            "subscript" => {
                if let Some(var) = left
                    .child_by_field_name("value")
                    .filter(|n| n.kind() == "identifier")
                {
                    self.locals
                        .entry((b.scope, text(var, self.source)))
                        .or_default()
                        .push(b);
                }
            }
            "attribute" => {
                if left
                    .child_by_field_name("object")
                    .is_some_and(|n| text(n, self.source) == "self")
                    && let Some(field) = left.child_by_field_name("attribute")
                    && b.annotation.is_some()
                {
                    self.fields
                        .entry((b.class, text(field, self.source)))
                        .or_default()
                        .push(b);
                }
            }
            "pattern_list" | "tuple_pattern" | "list_pattern" => {
                for child in children(left) {
                    self.bind(child, b);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq, Debug)]
enum Operation {
    Attribute,
    Values,
    Get(bool),
    Pop(bool),
    Item,
}

impl Operation {
    fn work(self) -> usize {
        // Nodes evaluated in dict's return annotation and its matching overloads
        // in the builtins stub shipped by Jedi 0.20.0.
        match self {
            Self::Attribute => 0,
            Self::Item => 1,
            Self::Values => 4,
            Self::Get(default) => {
                if default {
                    10
                } else {
                    5
                }
            }
            Self::Pop(default) => {
                if default {
                    8
                } else {
                    3
                }
            }
        }
    }
}

type Inferred = HashMap<(usize, Operation), bool>;

struct Work<'map, 'tree, 'src> {
    total: usize,
    parameters: Inferred,
    expressions: Inferred,
    evaluating: HashSet<(usize, Operation)>,
    cache: HashMap<(usize, Operation), bool>,
    bindings: &'map Bindings<'tree, 'src>,
    flow: &'map branches::Bindings<'tree, 'src>,
}

impl<'tree> Work<'_, 'tree, '_> {
    fn instantiate(&mut self, b: Binding<'_>, op: Operation) -> Option<bool> {
        let a = b.annotation?;
        let constructor = self
            .bindings
            .imports
            .constructor_work(a, self.bindings.source)?;
        let cache = if b.parameter {
            &mut self.parameters
        } else {
            &mut self.expressions
        };
        let missing = *cache
            .entry((a.id(), Operation::Attribute))
            .or_insert_with(|| {
                self.total += constructor;
                self.total > CONTEXT_LIMIT
            });
        if op == Operation::Attribute {
            return Some(missing);
        }
        let absent = *cache.entry((a.id(), op)).or_insert_with(|| {
            self.total += op.work();
            self.total > CONTEXT_LIMIT
        });
        Some(missing || absent)
    }

    fn expr(&mut self, node: Node<'tree>, scope: usize, class: usize, op: Operation) -> bool {
        let key = (node.id(), op);
        if let Some(result) = self.cache.get(&key) {
            return *result;
        }
        if !self.evaluating.insert(key) {
            return false;
        }

        let result = match node.kind() {
            "identifier" => {
                let mut blocked = false;
                for b in self
                    .bindings
                    .locals
                    .get(&(scope, text(node, self.bindings.source)))
                    .into_iter()
                    .flatten()
                    .rev()
                {
                    if b.left.start_byte() >= node.start_byte()
                        || self.flow.rejects_definition(b.left, node)
                    {
                        continue;
                    }
                    if let Some(exhausted) = self.instantiate(*b, op) {
                        blocked |= exhausted;
                    } else if let Some(value) = b.value {
                        blocked |= self.expr(value, b.scope, b.class, op);
                    }
                    if b.left.kind() != "subscript" && b.block.is_none_or(|bl| contains(bl, node)) {
                        break;
                    }
                }
                blocked
            }
            "attribute" => node
                .child_by_field_name("object")
                .filter(|n| text(*n, self.bindings.source) == "self")
                .and_then(|_| node.child_by_field_name("attribute"))
                .and_then(|a| {
                    self.bindings
                        .fields
                        .get(&(class, text(a, self.bindings.source)))
                })
                .and_then(|bs| bs.last())
                .and_then(|b| self.instantiate(*b, op))
                .unwrap_or(false),
            "call" => {
                let Some(func) = node.child_by_field_name("function") else {
                    return false;
                };
                let args = node.child_by_field_name("arguments");
                if func.kind() == "attribute" {
                    let name = func
                        .child_by_field_name("attribute")
                        .map(|n| text(n, self.bindings.source))
                        .unwrap_or_default();
                    let default = args.is_some_and(|n| n.named_child_count() > 1);
                    let method = match name {
                        "get" => Some(Operation::Get(default)),
                        "pop" => Some(Operation::Pop(default)),
                        "items" | "values" | "keys" => Some(Operation::Values),
                        _ => None,
                    };
                    if let (Some(op), Some(rec)) = (method, func.child_by_field_name("object")) {
                        self.expr(rec, scope, class, op)
                    } else {
                        false
                    }
                } else if matches!(
                    text(func, self.bindings.source),
                    "list" | "tuple" | "set" | "iter" | "next" | "enumerate" | "sorted"
                ) {
                    args.and_then(|n| n.named_child(0))
                        .is_some_and(|v| self.expr(v, scope, class, op))
                } else {
                    false
                }
            }
            "subscript" => node
                .child_by_field_name("value")
                .is_some_and(|n| self.expr(n, scope, class, Operation::Item)),
            "parenthesized_expression"
            | "boolean_operator"
            | "conditional_expression"
            | "tuple"
            | "list" => {
                let mut blocked = false;
                for child in children(node) {
                    blocked |= self.expr(child, scope, class, op);
                }
                blocked
            }
            _ => false,
        };
        self.evaluating.remove(&key);
        self.cache.insert(key, result);
        result
    }
}

pub(super) fn unavailable<'tree>(
    root: Node<'tree>,
    source: &[u8],
    sites: &BTreeMap<usize, Site>,
    flow: &branches::Bindings<'tree, '_>,
) -> HashSet<usize> {
    let mut b = Bindings {
        source,
        imports: annotations::Imports::default(),
        locals: HashMap::new(),
        fields: HashMap::new(),
    };
    b.collect(root, root.id(), root.id(), None);
    let mut work = Work {
        total: 0,
        parameters: HashMap::new(),
        expressions: HashMap::new(),
        evaluating: HashSet::new(),
        cache: HashMap::new(),
        bindings: &b,
        flow,
    };
    let mut res = HashSet::new();
    for &pos in sites.keys() {
        let Some(rec) = receiver_at(root, pos) else {
            continue;
        };
        let scope = owner(rec, "function_definition").unwrap_or(root).id();
        let class = owner(rec, "class_definition").unwrap_or(root).id();
        work.expressions.clear();
        work.cache.clear();
        if work.expr(rec, scope, class, Operation::Attribute) {
            res.insert(pos);
        }
    }
    res
}
