#[path = "extra_edges.rs"]
mod extra_edges;
use super::imports::import_target;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use tree_sitter::{Node, Parser};

#[derive(Default)]
pub(super) struct Declaration {
    pub params: Option<String>,
    pub returns: Option<String>,
    pub modifiers: Option<String>,
    pub doc: Option<String>,
    pub decorators: Vec<String>,
}

pub(super) struct Source<'a> {
    pub import_details: super::imports::ImportDetails,
    pub extra_edges: extra_edges::ExtraEdges,
    pub language: &'a str,
    pub lines: usize,
    pub declarations: BTreeMap<(usize, String), Declaration>,
    pub imports: BTreeMap<(usize, String), i64>,
}

fn text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    &source[node.byte_range()]
}

fn field<'a>(node: Node<'_>, name: &str, source: &'a str) -> Option<&'a str> {
    node.child_by_field_name(name)
        .map(|value| text(value, source))
}

impl<'a> Source<'a> {
    pub fn claimed_call(
        &self,
        root: &Path,
        file: &str,
        call: &crate::model::Call,
        facts: &crate::model::ParsedFile,
        paths: &BTreeSet<String>,
    ) -> Option<(String, String)> {
        let callee = call.callee.as_str();
        if matches!(self.language, "lua" | "luau")
            && facts.symbols.iter().any(|symbol| {
                symbol
                    .name
                    .rsplit_once('.')
                    .is_some_and(|(_, name)| name == callee)
            })
        {
            return Some((
                callee.into(),
                format!("{}::{callee}", root.join(file).display()),
            ));
        }
        if self.language == "rust" {
            if facts.syntax.site(&call.caller, callee, call.line).is_some()
                && let Some((_, name)) = callee.rsplit_once('.')
            {
                return Some((
                    name.into(),
                    format!("{}::{callee}", root.join(file).display()),
                ));
            }
            let (owner, name) = callee.split_once("::")?;
            let identifier = name.strip_prefix("r#").unwrap_or(name);
            if !identifier.is_empty()
                && identifier
                    .chars()
                    .all(|ch| ch == '_' || ch.is_alphanumeric())
                && facts
                    .symbols
                    .iter()
                    .any(|s| s.kind == "Class" && s.name == owner)
            {
                return Some((
                    name.into(),
                    format!("{}::{owner}.{name}", root.join(file).display()),
                ));
            }
            return None;
        }
        if self.language != "python" || !self.extra_edges.direct_name(callee) {
            return None;
        }
        let binding = facts
            .imports
            .iter()
            .rev()
            .find(|b| b.local == callee && b.imported != "*")?;
        let origin = import_target(file, &binding.module, "python", paths)?;
        let claimed = format!("{}::{}", root.join(origin).display(), binding.imported);
        Some((binding.imported.clone(), claimed))
    }

    pub(super) fn from_snapshot(
        path: &Path,
        bytes: &[u8],
        facts: &'a crate::model::ParsedFile,
    ) -> Result<Self> {
        let text = crate::parser::decode(path, bytes)?;
        if let Some(custom) = &facts.syntax.custom_language {
            return Ok(Self::plain(custom, &text));
        }
        let mut source = Self::parse(path, &text)?;
        if facts.cfamily.language == "cpp" {
            source.language = "cpp";
        }
        Ok(source)
    }
    fn plain(language: &'a str, source: &str) -> Self {
        let lines = if language == "robot" {
            source.lines().count().max(1)
        } else {
            source.bytes().filter(|&b| b == b'\n').count() + 1
        };
        Self {
            language,
            lines,
            declarations: Default::default(),
            imports: Default::default(),
            extra_edges: Default::default(),
            import_details: Default::default(),
        }
    }
    pub fn parse(path: &Path, source: &str) -> Result<Self> {
        let normalized = crate::parser::normalized_path(path);
        let path = normalized.as_ref();
        if let Some(language) = crate::parser::extensions::web::language(path) {
            let page = crate::parser::extensions::web::Page::read(language, source)?;
            let mut parsed = Self::parse(page.script_path(), page.source())?;
            parsed.language = language;
            return Ok(parsed);
        }
        let language = if crate::parser::extensions::blade::matches(path) {
            Some("blade")
        } else if crate::parser::extensions::notebook::export(path, source) {
            Some("notebook")
        } else if crate::parser::bash::supports(path, source.as_bytes()) {
            Some("bash")
        } else {
            match path.extension().and_then(|s| s.to_str()) {
                Some(ext) if crate::parser::extensions::language(ext).is_some() => {
                    crate::parser::extensions::language(ext)
                }
                Some("rb") => Some("ruby"),
                Some("tf" | "hcl") => Some("hcl"),
                Some("yaml" | "yml" | "properties") => Some("yaml"),
                Some(ext) if crate::parser::sql::supports(ext) => Some("sql"),
                Some(ext) if crate::parser::cfamily::supports(ext) => Some("c"),
                Some("lua") => Some("lua"),
                Some("luau") => Some("luau"),
                Some("php") => Some("php"),
                Some("sol") => Some("solidity"),
                Some("cs") => Some("csharp"),
                Some("java") => Some("java"),
                Some("go") => Some("go"),
                Some("json") => Some("json"),
                _ => None,
            }
        };
        if let Some(language) = language {
            return Ok(Self::plain(language, source));
        }
        let (language, grammar) = match path.extension().and_then(|ext| ext.to_str()) {
            Some("py") => ("python", tree_sitter_python::LANGUAGE),
            Some("rs") => ("rust", tree_sitter_rust::LANGUAGE),
            Some("tsx") => ("tsx", tree_sitter_typescript::LANGUAGE_TSX),
            Some("ts" | "cts" | "mts" | "astro") => {
                ("typescript", tree_sitter_typescript::LANGUAGE_TYPESCRIPT)
            }
            Some("js" | "jsx" | "mjs" | "cjs") => ("javascript", tree_sitter_javascript::LANGUAGE),
            _ => bail!("unsupported source language for {}", path.display()),
        };
        let mut parser = Parser::new();
        parser.set_language(&grammar.into())?;
        let tree = parser
            .parse(source, None)
            .context("parsing declaration signatures")?;
        let mut result = Self {
            import_details: Default::default(),
            extra_edges: extra_edges::ExtraEdges::collect(tree.root_node(), source, language),
            language,
            lines: source.bytes().filter(|b| *b == b'\n').count() + 1,
            declarations: BTreeMap::new(),
            imports: BTreeMap::new(),
        };
        let mut pending = vec![tree.root_node()];
        while let Some(node) = pending.pop() {
            let line = node.start_position().row + 1;
            result.import_details.observe(node, source, language);
            match node.kind() {
                "struct_item" | "enum_item" | "trait_item" if language == "rust" => {
                    if let Some(name) = field(node, "name", source)
                        && let Some(doc) = crate::parser::rust::doc(node, source)
                    {
                        result.declarations.insert(
                            (line, name.into()),
                            Declaration {
                                doc: Some(doc),
                                ..Default::default()
                            },
                        );
                    }
                }
                "function_definition"
                | "function_item"
                | "function_signature_item"
                | "function_declaration"
                | "generator_function_declaration"
                | "method_definition"
                | "class_definition"
                | "arrow_function"
                | "function_expression" => {
                    let name = field(node, "name", source).or_else(|| {
                        let parent = node.parent()?;
                        (parent.kind() == "variable_declarator")
                            .then(|| field(parent, "name", source))
                            .flatten()
                    });
                    if let Some(name) = name {
                        let doc = match language {
                            "python" => super::docs::python(node, source),
                            "rust" => crate::parser::rust::doc(node, source),
                            _ => None,
                        };
                        let is_async = node.child(0).is_some_and(|n| n.kind() == "async");
                        let decorators: Vec<_> = if language == "rust" {
                            crate::parser::rust::attributes(node, source)
                                .map(str::to_owned)
                                .collect()
                        } else {
                            vec![]
                        };
                        result.declarations.insert(
                            (line, name.to_owned()),
                            Declaration {
                                params: field(node, "parameters", source).map(str::to_owned),
                                returns: if language == "rust" {
                                    None
                                } else {
                                    field(node, "return_type", source).map(str::to_owned)
                                },
                                modifiers: if decorators.is_empty() {
                                    is_async.then(|| "async".into())
                                } else {
                                    Some(decorators.join(","))
                                },
                                doc,
                                decorators,
                            },
                        );
                    }
                }
                "use_declaration" => {
                    if let Some(arg) = node.child_by_field_name("argument") {
                        for (_, module) in super::imports::rust::bindings(arg, source) {
                            *result.imports.entry((line, module)).or_default() += 1;
                        }
                    }
                }
                "import_from_statement" => {
                    if let Some(module) = field(node, "module_name", source) {
                        *result.imports.entry((line, module.to_owned())).or_default() += 1;
                    }
                }
                "import_statement" if language == "python" => {
                    let mut cursor = node.walk();
                    for item in node.children_by_field_name("name", &mut cursor) {
                        let name = field(item, "name", source).unwrap_or(text(item, source));
                        *result.imports.entry((line, name.to_owned())).or_default() += 1;
                    }
                }
                "import_statement" | "export_statement" => {
                    if let Some(module) = field(node, "source", source) {
                        let module = module.trim_matches(['\'', '"']).to_owned();
                        // Re-exports invalidate importers, but only import statements emit parser edges.
                        *result.imports.entry((line, module)).or_default() +=
                            i64::from(node.kind() == "import_statement");
                    }
                }
                _ => {}
            }
            let mut cursor = node.walk();
            pending.extend(node.named_children(&mut cursor));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_counts_follow_statements_and_keep_reexport_dependencies() -> Result<()> {
        for (file, code, expected) in [
            (
                "sample.py",
                "import item, item as alt; import other",
                vec![("item", 2), ("other", 1)],
            ),
            (
                "sample.rs",
                "use lib::{item, item as alt, other}; use lib::item;",
                vec![("lib::item", 3), ("lib::other", 1)],
            ),
            (
                "sample.ts",
                "import 'item'; export * from 'item'; import 'item'; export * from 'other';",
                vec![("item", 2), ("other", 0)],
            ),
        ] {
            let source = Source::parse(Path::new(file), code)?;
            assert_eq!(
                source.imports,
                expected
                    .into_iter()
                    .map(|(name, count)| ((1, name.into()), count))
                    .collect(),
                "{file}"
            );
        }
        Ok(())
    }

    #[test]
    fn from_import_counts_each_submodule_once_per_statement() -> Result<()> {
        let source = Source::parse(
            Path::new("sample.py"),
            "from pkg import item, item as alt, other; from pkg import item",
        )?;
        assert_eq!(source.imports[&(1, "pkg".into())], 2);
        let paths = ["pkg/__init__.py", "pkg/item.py", "pkg/other.py"]
            .map(str::to_owned)
            .into();
        let rows = source.extra_edges.rows(
            Path::new(""),
            "sample.py",
            &crate::model::ParsedFile::default(),
            &paths,
            None,
        );
        let mut modules = rows
            .into_iter()
            .map(|(_, _, target, _)| target)
            .collect::<Vec<_>>();
        modules.sort();
        assert_eq!(modules, ["pkg/item.py", "pkg/item.py", "pkg/other.py"]);
        Ok(())
    }
}
