use super::text;
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct Imports<'s>(HashMap<(usize, &'s str), Option<String>>);

impl<'s> Imports<'s> {
    pub(super) fn bind(&mut self, scope: usize, name: &'s str) {
        self.0.insert((scope, name), None);
    }

    pub(super) fn import(&mut self, node: Node<'_>, scope: usize, source: &'s [u8]) {
        let module = node
            .child_by_field_name("module_name")
            .map(|n| text(n, source));
        let mut c = node.walk();
        for item in node.children_by_field_name("name", &mut c) {
            let name = text(item.child_by_field_name("name").unwrap_or(item), source);
            let local = item
                .child_by_field_name("alias")
                .map(|n| text(n, source))
                .unwrap_or(name);
            let target = module.map_or_else(|| name.to_owned(), |m| format!("{m}.{name}"));
            self.0
                .entry((scope, local))
                .and_modify(|v| {
                    if v.as_ref() != Some(&target) {
                        *v = None;
                    }
                })
                .or_insert(Some(target));
        }
    }

    fn resolve(&self, node: Node<'_>, source: &[u8]) -> String {
        let node = if node.kind() == "type" {
            node.named_child(0).unwrap_or(node)
        } else {
            node
        };
        if node.kind() == "attribute"
            && let (Some(owner), Some(name)) = (
                node.child_by_field_name("object"),
                node.child_by_field_name("attribute"),
            )
        {
            return format!("{}.{}", self.resolve(owner, source), text(name, source));
        }
        if node.kind() != "identifier" {
            return String::new();
        }
        let raw = text(node, source);
        let mut scope = Some(node);
        while let Some(n) = scope {
            if super::super::is_scope(n)
                && let Some(target) = self.0.get(&(n.id(), raw))
            {
                return target.clone().unwrap_or_default();
            }
            scope = n.parent();
        }
        match raw {
            "str" | "dict" => format!("builtins.{raw}"),
            _ => String::new(),
        }
    }

    pub(super) fn constructor_work(&self, annotation: Node<'_>, source: &[u8]) -> Option<usize> {
        let ty = annotation.named_child(0)?;
        let (constructor, key, value) = match ty.kind() {
            "generic_type" => {
                let args = ty.named_child(1)?;
                if args.named_child_count() != 2 {
                    return None;
                }
                (
                    ty.named_child(0)?,
                    args.named_child(0)?,
                    args.named_child(1)?,
                )
            }
            "subscript" => {
                let mut c = ty.walk();
                let mut args = ty.children_by_field_name("subscript", &mut c);
                let pair = (ty.child_by_field_name("value")?, args.next()?, args.next()?);
                if args.next().is_some() {
                    return None;
                }
                pair
            }
            _ => return None,
        };
        if !matches!(
            self.resolve(constructor, source).as_str(),
            "builtins.dict" | "typing.Dict"
        ) {
            return None;
        }
        // Nodes evaluated in Jedi 0.20's dict.__init__ overloads: overload
        // and _VT, two Mapping signatures, Iterable[tuple], and three dicts.
        // The concrete string-key overload adds Iterable[tuple[str, V]].
        let string_overload = self.resolve(key, source) == "builtins.str"
            && self.resolve(value, source) != "typing.Any";
        Some(22 + 4 * usize::from(string_overload))
    }
}
