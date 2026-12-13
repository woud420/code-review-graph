use super::{
    Extractor,
    bindings::{Local, local_binding},
};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

impl<'s> Extractor<'s> {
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

    pub(super) fn filter_constructors(
        &mut self,
        sites: Vec<(usize, Node<'_>)>,
        scopes: &mut super::bindings::Scopes<'s>,
    ) {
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
            let local = local_binding(node, name, self.source, scopes);
            let binding = imports.get(name).filter(|_| local.is_none());
            let visible = if member {
                binding.is_some_and(|import| import.imported == "*")
            } else {
                !builtin(name) || binding.is_some() || declarations.contains(name)
            };
            if !visible || matches!(local, Some(Local::Value | Local::Callback)) {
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
