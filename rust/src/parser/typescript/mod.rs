mod bindings;
mod constructors;
mod modules;
#[cfg(test)]
mod tests;

use std::path::Path;

use anyhow::{Result, anyhow, bail};
use tree_sitter::{Node, Parser};

use super::syntax::{disambiguate, field, qualified};
use crate::model::{Call, ParsedFile, Symbol, syntax::Definition};

pub fn parse_typescript(path: &Path, source: &str) -> Result<ParsedFile> {
    let (language, grammar) = match path.extension().and_then(|ext| ext.to_str()) {
        Some("tsx") => ("tsx", tree_sitter_typescript::LANGUAGE_TSX),
        Some("ts" | "cts" | "mts" | "astro") => {
            ("typescript", tree_sitter_typescript::LANGUAGE_TYPESCRIPT)
        }
        Some("js" | "jsx" | "cjs" | "mjs") => ("javascript", tree_sitter_javascript::LANGUAGE),
        _ => bail!(
            "unsupported JavaScript or TypeScript path {}",
            path.display()
        ),
    };
    let mut parser = Parser::new();
    parser.set_language(&grammar.into())?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| anyhow!("parser cancelled"))?;
    let mut extractor = Extractor {
        language,
        source,
        is_test: is_test_file(path),
        file: ParsedFile::default(),
    };
    extractor.walk(tree.root_node());
    Ok(extractor.file)
}

fn is_test_file(path: &Path) -> bool {
    let file = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    file.contains(".spec.")
        || file.contains(".test.")
        || path.components().any(|p| {
            matches!(
                p.as_os_str().to_str(),
                Some("tests" | "test" | "__tests__" | "spec")
            )
        })
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk()).collect()
}

fn function_value(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "function_expression" | "arrow_function" | "generator_function" | "function"
    )
}

struct Extractor<'a> {
    language: &'static str,
    source: &'a str,
    is_test: bool,
    file: ParsedFile,
}

impl<'s> Extractor<'s> {
    fn text(&self, node: Node<'_>) -> &'s str {
        &self.source[node.byte_range()]
    }

    fn name(&self, node: Node<'_>) -> &'s str {
        self.text(node).trim_matches(['\'', '"', '`'])
    }

    fn binding(&self, node: Node<'_>) -> Option<&'s str> {
        node.child_by_field_name("name").map(|n| self.name(n))
    }

    fn method_identity(&mut self, node: Node<'_>, class: &str, name: &str) -> String {
        let kind = function_kind(name);
        let parent = (!class.is_empty()).then_some(class);
        let params = field(node, "parameters", self.source);
        let returns = field(node, "return_type", self.source);
        let id = disambiguate(
            &self.file,
            qualified(class, name),
            (
                kind,
                name,
                parent,
                self.language,
                params,
                returns,
                None::<&str>,
                self.is_test || kind == "Test",
            ),
        );
        self.file.syntax.declarations.insert(
            id.clone(),
            Definition {
                params: params.map(str::to_owned),
                returns: returns.map(str::to_owned),
                ..Default::default()
            },
        );
        id
    }

    fn symbol(&mut self, node: Node<'_>, kind: &str, name: &str) {
        self.file.symbols.push(Symbol {
            kind: kind.into(),
            name: name.into(),
            start_line: node.start_position().row + 1,
            end_line: node.end_position().row + 1,
        });
    }

    fn call(&mut self, caller: &str, callee: &str, node: Node<'_>) {
        self.file.calls.push(Call {
            caller: caller.into(),
            callee: callee.into(),
            line: node.start_position().row + 1,
        });
    }

    fn reference(&self, node: Node<'_>) -> Option<String> {
        let mut parts = Vec::new();
        let mut base = node;
        while base.kind() == "member_expression" {
            let property = base.child_by_field_name("property")?;
            parts.push(self.text(property));
            base = base.child_by_field_name("object")?;
        }
        if !matches!(base.kind(), "identifier" | "this" | "super" | "import") {
            return None;
        }
        parts.push(self.text(base));
        parts.reverse();
        Some(parts.join("."))
    }

    fn record_call(&mut self, node: Node<'_>, scope: &str, class: &str) -> Option<String> {
        let target = node.child_by_field_name("function")?;
        let reference = if let Some(reference) = self.reference(target) {
            reference
        } else {
            let property = target.child_by_field_name("property")?;
            self.call(scope, self.text(property), node);
            return None;
        };
        self.record_module_import(node, &reference);
        if reference == "import" {
            return None;
        }
        if self.is_test {
            let base = reference.split('.').next().unwrap_or("");
            if matches!(
                base,
                "it" | "test"
                    | "describe"
                    | "beforeEach"
                    | "afterEach"
                    | "beforeAll"
                    | "afterAll"
                    | "suite"
            ) {
                let description = node
                    .child_by_field_name("arguments")
                    .and_then(|args| {
                        children(args)
                            .into_iter()
                            .find(|n| matches!(n.kind(), "string" | "template_string"))
                    })
                    .map(|arg| {
                        self.name(arg)
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .filter(|text| !text.is_empty());
                let line = node.start_position().row + 1;
                let name = match description {
                    Some(text) => format!(
                        "{base}:{}@L{line}",
                        text.chars().take(200).collect::<String>()
                    ),
                    None => format!("{base}@L{line}"),
                };
                self.symbol(node, "Test", &name);
                if scope != "<module>" {
                    self.file
                        .typescript
                        .containers
                        .insert(name.clone(), scope.to_owned());
                }
                return Some(name);
            }
        }
        let raw = reference
            .strip_prefix("this.")
            .filter(|_| !class.is_empty())
            .map(|method| format!("{class}.{method}"))
            .unwrap_or_else(|| reference.clone());
        if let Some((prefix, _)) = reference.rsplit_once('.') {
            let mut evidence = serde_json::json!({"member_call":reference});
            if !prefix.contains('.') {
                evidence["receiver"] = serde_json::json!(prefix);
            } else if let Some(field) = prefix
                .strip_prefix("this.")
                .filter(|name| !name.contains('.'))
            {
                evidence["receiver"] = serde_json::json!(field);
            }
            if let Some(receiver) = evidence["receiver"].as_str()
                && let Some(ty) = bindings::parameter_type(node, receiver, self.source)
            {
                evidence["receiver_type"] = serde_json::json!(ty);
                evidence["receiver_resolution"] = serde_json::json!("typed_receiver_unresolved");
            }
            self.file.typescript.members.push((
                scope.to_owned(),
                raw.clone(),
                node.start_position().row + 1,
                evidence,
            ));
        }
        self.call(scope, &raw, node);
        None
    }

    fn walk(&mut self, root: Node<'_>) {
        let mut constructors = Vec::new();
        let mut scopes = bindings::Scopes::default();
        let mut stack = vec![(root, "<module>".to_owned(), String::new())];
        while let Some((node, mut caller, mut class)) = stack.pop() {
            let mut nested = children(node);
            let parent = node.parent();
            match node.kind() {
                "import_statement" => {
                    self.es_import(node);
                    continue;
                }
                "export_statement" => self.es_export(node),
                "class_declaration"
                | "abstract_class_declaration"
                | "class"
                | "interface_declaration"
                | "type_alias_declaration"
                | "enum_declaration" => {
                    if let Some(name) = self.binding(node) {
                        class = name.to_owned();
                        caller.clone_from(&class);
                        self.symbol(node, "Class", &class);
                        if matches!(
                            node.kind(),
                            "interface_declaration" | "type_alias_declaration"
                        ) {
                            self.file.typescript.kinds.insert(
                                class.clone(),
                                serde_json::json!({"typescript_kind":node.kind()}),
                            );
                        }
                        for base in nested
                            .iter()
                            .filter(|n| n.kind() == "class_heritage")
                            .flat_map(|n| children(*n))
                            .filter(|n| n.kind() == "extends_clause")
                            .filter_map(|n| n.child_by_field_name("value"))
                        {
                            let base = self.text(base).to_owned();
                            self.file
                                .typescript
                                .bases
                                .entry(class.clone())
                                .or_default()
                                .push(base);
                        }
                    }
                }
                "function_declaration"
                | "generator_function_declaration"
                | "method_definition"
                | "abstract_method_signature" => {
                    if let Some(name) = self.binding(node) {
                        caller = if node.kind() == "method_definition" {
                            self.method_identity(node, &class, name)
                        } else {
                            qualified(&class, name)
                        };
                        self.symbol(node, function_kind(name), &caller);
                    }
                }
                "variable_declarator" | "public_field_definition" | "field_definition" => {
                    if let (Some(name), Some(value)) = (
                        node.child_by_field_name("name")
                            .or_else(|| node.child_by_field_name("property")),
                        node.child_by_field_name("value"),
                    ) && function_value(value)
                    {
                        // Field decorators run in the declaring scope.
                        if node.kind() != "variable_declarator" {
                            stack.extend(
                                nested
                                    .iter()
                                    .rev()
                                    .filter(|&&n| n != value && n != name)
                                    .map(|&n| (n, "<module>".to_owned(), class.clone())),
                            );
                        }
                        let name = self.name(name);
                        caller = if class.is_empty() {
                            name.into()
                        } else {
                            format!("{class}.{name}")
                        };
                        let declaration = parent
                            .filter(|p| {
                                matches!(p.kind(), "lexical_declaration" | "variable_declaration")
                            })
                            .unwrap_or(node);
                        self.symbol(declaration, function_kind(name), &caller);
                        nested = children(value);
                    }
                }
                "assignment_expression" => {
                    if let Some(left) = node.child_by_field_name("left")
                        && left.kind() == "member_expression"
                        && let Some(right) = node.child_by_field_name("right")
                        && function_value(right)
                        && let Some(name) = self.reference(left)
                    {
                        caller = name;
                        self.symbol(node, "Function", &caller);
                        nested = children(right);
                    }
                }
                "new_expression" => {
                    if let Some(target) = self.constructor(node) {
                        constructors.push((self.file.calls.len(), node));
                        self.call(&caller, &target, node);
                    }
                }
                "call_expression" => {
                    if let Some(test) = self.record_call(node, &caller, &class) {
                        caller = test;
                    }
                }
                "jsx_opening_element" | "jsx_self_closing_element" => {
                    if let Some(target) = node
                        .child_by_field_name("name")
                        .and_then(|n| self.reference(n))
                        && (target.starts_with(char::is_uppercase) || target.contains('.'))
                    {
                        self.call(&caller, &target, node);
                    }
                }
                "identifier" | "shorthand_property_identifier" | "type_identifier"
                    if (is_value_or_type_reference(node)
                        || bindings::jsx_prop(node, self.source, &mut scopes))
                        && super::reference_name(self.text(node)) =>
                {
                    self.file.typescript.references.push((
                        caller.clone(),
                        self.text(node).to_owned(),
                        node.start_position().row + 1,
                    ));
                }
                "if_statement" => {
                    if let Some(mut cond) = node.child_by_field_name("condition") {
                        while cond.kind() == "parenthesized_expression" {
                            let Some(inner) = cond.named_child(0) else {
                                break;
                            };
                            cond = inner;
                        }
                        if matches!(self.text(cond), "false" | "0")
                            && let Some(dead) = node.child_by_field_name("consequence")
                        {
                            self.branch_imports(dead);
                            nested.retain(|n| *n != dead);
                        }
                    }
                }
                _ => {}
            }
            stack.extend(
                nested
                    .into_iter()
                    .rev()
                    .map(|child| (child, caller.clone(), class.clone())),
            );
        }
        self.filter_constructors(constructors, &mut scopes);
    }
}

fn is_value_or_type_reference(node: Node<'_>) -> bool {
    let Some(p) = node.parent() else {
        return false;
    };
    if node.kind() == "type_identifier" {
        if std::iter::successors(node.parent(), |v| v.parent())
            .take_while(|v| {
                matches!(
                    v.kind(),
                    "array_type"
                        | "type_arguments"
                        | "generic_type"
                        | "union_type"
                        | "intersection_type"
                )
            })
            .any(|v| {
                v.kind() == "type_arguments"
                    && v.parent().is_some_and(|p| p.kind() == "call_expression")
            })
        {
            return true;
        }
        return std::iter::successors(Some(p), |n| n.parent())
            .take_while(|n| {
                matches!(
                    n.kind(),
                    "type_annotation"
                        | "union_type"
                        | "array_type"
                        | "type_arguments"
                        | "generic_type"
                        | "intersection_type"
                        | "object_type"
                )
            })
            .any(|n| n.kind() == "type_annotation");
    }
    if node.kind() == "shorthand_property_identifier" {
        return true;
    }
    match p.kind() {
        "arguments" | "array" => true,
        "pair" => p.child_by_field_name("value") == Some(node),
        "assignment_expression" => {
            p.child_by_field_name("right") == Some(node)
                && p.child_by_field_name("left").is_some_and(|n| {
                    matches!(n.kind(), "member_expression" | "subscript_expression")
                })
        }
        _ => false,
    }
}

fn function_kind(name: &str) -> &'static str {
    if name.starts_with("test_")
        || name.starts_with("Test")
        || name.ends_with("_test")
        || name.ends_with("_spec")
    {
        "Test"
    } else {
        "Function"
    }
}
