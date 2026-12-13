use super::{Extractor, children, function_value};
use crate::model::{
    Export, Import,
    typescript::{ImportForm, ModuleImport},
};
use tree_sitter::Node;

fn has_token(node: Node<'_>, kind: &str) -> bool {
    node.children(&mut node.walk()).any(|n| n.kind() == kind)
}

fn import_form(node: Node<'_>) -> ImportForm {
    if has_token(node, "type") {
        return ImportForm::TypeOnly;
    }
    let clause = node
        .named_children(&mut node.walk())
        .find(|child| child.kind() == "import_clause");
    if let Some(clause) = clause
        && clause.named_child_count() == 1
        && let Some(names) = clause
            .named_child(0)
            .filter(|n| n.kind() == "named_imports")
    {
        let mut cursor = names.walk();
        let mut items = names
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "import_specifier")
            .peekable();
        if items.peek().is_some() && items.all(|n| has_token(n, "type")) {
            return ImportForm::InlineTypes;
        }
    }
    ImportForm::Statement
}

impl<'s> Extractor<'s> {
    fn import(&mut self, local: &str, imported: &str, module: &str) {
        self.file.imports.push(Import {
            local: local.into(),
            imported: imported.into(),
            module: module.into(),
        });
    }

    fn export(&mut self, name: &str, local: &str, module: Option<&str>) {
        self.file.exports.push(Export {
            name: name.into(),
            local: local.into(),
            module: module.map(str::to_owned),
        });
    }

    pub(super) fn es_import(&mut self, node: Node<'_>) {
        let Some(source) = node.child_by_field_name("source") else {
            return;
        };
        let module = self.name(source);
        self.file.typescript.imports.push(ModuleImport {
            module: module.into(),
            line: node.start_position().row + 1,
            form: import_form(node),
        });
        let count = self.file.imports.len();
        let mut stack = children(node);
        while let Some(child) = stack.pop() {
            match child.kind() {
                "import_clause" | "named_imports" => stack.extend(children(child)),
                "identifier" => self.import(self.text(child), "default", module),
                "namespace_import" => {
                    if let Some(local) = child.named_child(0) {
                        self.import(self.text(local), "*", module);
                    }
                }
                "import_specifier" => {
                    if let Some(imported) = child.child_by_field_name("name") {
                        let local = child.child_by_field_name("alias").unwrap_or(imported);
                        self.import(self.name(local), self.name(imported), module);
                    }
                }
                _ => {}
            }
        }
        if self.file.imports.len() == count {
            self.import("", "", module);
        }
    }

    pub(super) fn es_export(&mut self, node: Node<'_>) {
        let module = node.child_by_field_name("source").map(|src| self.name(src));
        let default = has_token(node, "default");
        if let Some(decl) = node.child_by_field_name("declaration") {
            if let Some(name) = self.binding(decl) {
                self.export(if default { "default" } else { name }, name, None);
            } else {
                for item in children(decl) {
                    if item.kind() == "variable_declarator"
                        && let Some(name) = self.binding(item)
                    {
                        self.export(name, name, None);
                    }
                }
            }
        } else if let Some(value) = node.child_by_field_name("value") {
            if default {
                let target = if value.kind() == "identifier" {
                    self.text(value)
                } else {
                    self.binding(value).unwrap_or("default")
                };
                self.export("default", target, None);
            }
        } else if has_token(node, "*") {
            self.export("*", "*", module);
        } else {
            for entry in children(node) {
                if entry.kind() == "namespace_export" {
                    if let Some(name) = entry.named_child(0) {
                        self.export(self.name(name), "*", module);
                    }
                } else if entry.kind() == "export_clause" {
                    for spec in children(entry) {
                        if let Some(local) = spec.child_by_field_name("name") {
                            let name = spec.child_by_field_name("alias").unwrap_or(local);
                            if self.name(name) == "default" {
                                self.file.typescript.named_default_export = true;
                            }
                            self.export(self.name(name), self.name(local), module);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn record_module_import(&mut self, node: Node<'_>, name: &str) {
        if !matches!(name, "require" | "import") {
            return;
        }
        let Some(args) = node.child_by_field_name("arguments") else {
            return;
        };
        let Some(arg) = args.named_child(0) else {
            return;
        };
        if args.named_child_count() != 1
            || !(arg.kind() == "string"
                || arg.kind() == "template_string" && !has_token(arg, "template_substitution"))
        {
            return;
        }
        let raw = self.text(arg);
        let Some(module) = raw.get(1..raw.len().saturating_sub(1)) else {
            return;
        };
        if module.is_empty() {
            return;
        }
        let deferred = name == "import"
            || std::iter::successors(node.parent(), |n| n.parent()).any(|n| {
                function_value(n)
                    || matches!(
                        n.kind(),
                        "function_declaration"
                            | "method_definition"
                            | "generator_function_declaration"
                    )
            });
        self.file.typescript.imports.push(ModuleImport {
            module: module.into(),
            line: node.start_position().row + 1,
            form: if deferred {
                ImportForm::Deferred
            } else {
                ImportForm::Require
            },
        });
        // File-wide aliases must be visible throughout the module. A require
        // inside a block still records a module dependency.
        let binding = node
            .parent()
            .filter(|decl| {
                decl.kind() == "variable_declarator"
                    && decl
                        .parent()
                        .and_then(|statement| statement.parent())
                        .is_some_and(|parent| {
                            parent.kind() == "program" || parent.kind() == "export_statement"
                        })
            })
            .and_then(|decl| decl.child_by_field_name("name"));
        match binding {
            Some(binding) if name == "require" && binding.kind() == "identifier" => {
                self.import(self.text(binding), "*", module)
            }
            Some(binding) if name == "require" && binding.kind() == "object_pattern" => {
                for field in children(binding) {
                    match field.kind() {
                        "shorthand_property_identifier_pattern" => {
                            self.import(self.text(field), self.text(field), module)
                        }
                        "pair_pattern" => {
                            if let (Some(key), Some(value)) = (
                                field.child_by_field_name("key"),
                                field.child_by_field_name("value"),
                            ) && value.kind() == "identifier"
                            {
                                self.import(self.text(value), self.name(key), module);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => self.import("", "", module),
        }
    }

    // Static dependencies survive a dead branch even when its ordinary calls are pruned.
    pub(super) fn branch_imports(&mut self, branch: Node<'_>) {
        let mut pending = vec![branch];
        while let Some(node) = pending.pop() {
            if node.kind() == "call_expression"
                && let Some(target) = node.child_by_field_name("function")
            {
                self.record_module_import(node, self.text(target));
            }
            pending.extend(children(node).into_iter().rev());
        }
    }
}
