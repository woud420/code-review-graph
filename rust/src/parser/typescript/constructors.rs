use super::{Extractor, children};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

impl Extractor<'_> {
    pub(super) fn constructor(&self, node: Node<'_>) -> Option<String> {
        let target = node.child_by_field_name("constructor")?;
        match target.kind() {
            "identifier" => Some(self.text(target).to_owned()),
            "member_expression" => {
                let base = target.child_by_field_name("object")?;
                let member = target.child_by_field_name("property")?;
                (base.kind() == "identifier" && member.kind() == "property_identifier")
                    .then(|| format!("{}.{}", self.text(base), self.text(member)))
            }
            _ => None,
        }
    }

    pub(super) fn filter_constructors(&mut self, sites: Vec<(usize, Node<'_>)>) {
        if sites.is_empty() {
            return;
        }
        // Declarations and imports can follow the function that uses them.
        let imports: HashMap<_, _> = self
            .file
            .imports
            .iter()
            .map(|binding| (binding.local.as_str(), binding))
            .collect();
        let declarations: HashSet<_> = self
            .file
            .symbols
            .iter()
            .filter(|symbol| !self.file.typescript.kinds.contains_key(&symbol.name))
            .map(|symbol| symbol.name.as_str())
            .collect();
        let mut scopes = HashMap::new();
        let mut sites = sites.into_iter().peekable();
        let mut index = 0;
        let mut removed = 0;
        self.file.calls.retain(|call| {
            let current = index;
            index += 1;
            let Some((_, node)) = sites.next_if(|(i, _)| *i == current) else {
                return true;
            };
            let (name, member) = call
                .callee
                .split_once('.')
                .map_or((call.callee.as_str(), false), |(base, _)| (base, true));
            let local = local_binding(node, name, self.source, &mut scopes);
            let binding = imports.get(name).filter(|_| local.is_none());
            let visible = if member {
                binding.is_some_and(|import| import.imported == "*")
            } else {
                !builtin(name) || binding.is_some() || declarations.contains(name)
            };
            if !visible || local == Some(Local::Value) {
                removed += 1;
                return false;
            }
            self.file
                .typescript
                .constructor_modules
                .insert(current - removed, binding.map(|i| i.module.clone()));
            true
        });
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Local {
    Constructor,
    Value,
}

fn local_binding<'s>(
    node: Node<'_>,
    name: &str,
    source: &'s str,
    scopes: &mut HashMap<usize, HashMap<&'s str, Local>>,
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
                    for binding in children(declaration)
                        .iter()
                        .filter_map(|v| v.child_by_field_name("name"))
                    {
                        bindings_in(binding, source, &mut names);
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

fn builtin(name: &str) -> bool {
    matches!(
        name,
        "AbortController"
            | "AggregateError"
            | "Array"
            | "ArrayBuffer"
            | "Audio"
            | "BigInt64Array"
            | "BigUint64Array"
            | "Blob"
            | "Boolean"
            | "BroadcastChannel"
            | "Buffer"
            | "CustomEvent"
            | "DOMException"
            | "DOMParser"
            | "DataView"
            | "Date"
            | "Error"
            | "EvalError"
            | "Event"
            | "EventSource"
            | "EventTarget"
            | "File"
            | "FileReader"
            | "FinalizationRegistry"
            | "Float32Array"
            | "Float64Array"
            | "FormData"
            | "Function"
            | "Headers"
            | "Image"
            | "Int16Array"
            | "Int32Array"
            | "Int8Array"
            | "IntersectionObserver"
            | "KeyboardEvent"
            | "Map"
            | "MessageChannel"
            | "MessageEvent"
            | "MouseEvent"
            | "MutationObserver"
            | "Notification"
            | "Number"
            | "Object"
            | "PerformanceObserver"
            | "Promise"
            | "Proxy"
            | "RangeError"
            | "ReadableStream"
            | "ReferenceError"
            | "RegExp"
            | "Request"
            | "ResizeObserver"
            | "Response"
            | "Set"
            | "SharedArrayBuffer"
            | "String"
            | "SyntaxError"
            | "TextDecoder"
            | "TextEncoder"
            | "TransformStream"
            | "TypeError"
            | "URIError"
            | "URL"
            | "URLSearchParams"
            | "Uint16Array"
            | "Uint32Array"
            | "Uint8Array"
            | "Uint8ClampedArray"
            | "WeakMap"
            | "WeakRef"
            | "WeakSet"
            | "WebSocket"
            | "Worker"
            | "WritableStream"
            | "XMLHttpRequest"
    )
}
