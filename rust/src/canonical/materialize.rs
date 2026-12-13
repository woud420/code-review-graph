use super::{
    Declaration, NodeRow, Source, Writer, edge, evidence, hcl, import_edge, import_target,
    imports::{self, typescript},
    qualified, semantic_base, write_node, yaml,
};
use crate::model::ParsedFile;
use anyhow::{Context, Result};
use rusqlite::{Connection, Transaction, params};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

impl<'a> Writer<'a> {
    pub(super) fn new(
        root: &'a Path,
        staging: &'a Connection,
        paths: &'a BTreeSet<String>,
    ) -> Result<Self> {
        Ok(Self {
            rust_modules: Default::default(),
            hcl: hcl::Modules::load(root, staging)?,
            ts_paths: crate::config::typescript::TsPaths::load(root, paths.iter()),
            staging,
            root,
            paths,
        })
    }

    pub(super) fn materialize_file(
        &self,
        tx: &Transaction<'_>,
        relative: &str,
        facts: &ParsedFile,
        source: &Source,
        sha: &str,
        returns: &evidence::ReturnIndex,
    ) -> Result<()> {
        let root = self.root;
        let test_file = crate::model::test_file(relative, root.to_str());
        let full_path = root.join(relative);
        let path = full_path.to_str().context("non UTF-8 path")?;
        if source.language == "hcl" {
            hcl::declarations(tx, path, sha, source.lines, test_file, facts)?;
            return self.hcl.edges(tx, path, &facts.hcl);
        }
        if source.language == "yaml" {
            return yaml::materialize(tx, path, sha, source.lines, test_file, facts);
        }
        let notebook = facts.syntax.notebook.as_ref();
        if notebook.is_some_and(|n| n.kernel.is_empty()) {
            return Ok(());
        }
        write_symbols(tx, path, facts, source, sha, test_file)?;
        self.write_dependencies(tx, relative, path, facts, source, returns)
    }

    fn write_syntax_edges(
        &self,
        tx: &Transaction<'_>,
        relative: &str,
        path: &str,
        facts: &ParsedFile,
        language: &str,
    ) -> Result<()> {
        if facts.syntax.edges.is_empty() {
            return Ok(());
        }
        let Self {
            root,
            paths,
            staging,
            ..
        } = self;
        let full_path = Path::new(path);
        let type_links = crate::graph::types::read(staging, relative, &facts.syntax.edges)?;
        let mut insert = tx.prepare_cached(
            "INSERT INTO imported(kind,source,target,path,line,extra) VALUES(?,?,?,?,?,?)
             ON CONFLICT DO UPDATE SET extra=excluded.extra,occurrences=occurrences+1",
        )?;
        for (idx, e) in facts.syntax.edges.iter().enumerate() {
            if let Some(bound) = type_links.get(&idx) {
                let mut extra = e.extra.clone();
                if let Some(fields) = extra.as_object_mut() {
                    fields.remove("csharp_scopes");
                    fields.remove("scope");
                    fields.remove("wildcard_base");
                }
                let target = match bound {
                    Some((file, name)) => qualified(&root.join(file).to_string_lossy(), name),
                    None if e.kind == "REFERENCES" => continue,
                    None => e.target.clone(),
                };
                if e.kind == "INHERITS" {
                    extra["base_type"] = serde_json::json!(e.target);
                }
                insert.execute(params![
                    e.kind,
                    qualified(path, &e.owner),
                    target,
                    path,
                    e.line as i64,
                    extra.to_string()
                ])?;
                continue;
            }
            let reference = ((language == "vbnet"
                && matches!(e.kind.as_str(), "IMPLEMENTS" | "INHERITS")
                && e.extra.get("vbnet_unresolved").is_none())
                || e.kind == "REFERENCES"
                    && matches!(language, "julia" | "verilog")
                    && facts.syntax.declarations.contains_key(&e.target))
            .then(|| qualified(path, &e.target));
            let robot = (language == "robot" && e.extra["robot_setting"] == "resource")
                .then(|| crate::parser::extensions::robot::resource(full_path, &e.target));
            let snippet = (language == "liquid" && e.kind == "IMPORTS_FROM")
                .then(|| {
                    crate::parser::extensions::liquid::snippet(root, relative, &e.target, paths)
                })
                .flatten();
            let relative_import = e.kind == "IMPORTS_FROM"
                && (matches!(language, "nix" | "xslt" | "html")
                    || (language == "zig" && e.target.ends_with(".zig")));
            let local = relative_import
                .then(|| full_path.parent()?.join(&e.target).canonicalize().ok())
                .flatten()
                .filter(|p| {
                    p.is_file()
                        && (language != "xslt"
                            || p.strip_prefix(root)
                                .ok()
                                .and_then(Path::to_str)
                                .is_some_and(|r| paths.contains(r)))
                })
                .map(|p| p.to_string_lossy().into_owned());
            let php = (language == "php" && e.kind == "IMPORTS_FROM")
                .then(|| {
                    crate::parser::php::imports::local_file(root, relative, &e.target, |p| {
                        paths.contains(p)
                    })
                })
                .flatten()
                .map(|f| root.join(f).to_string_lossy().into_owned());
            insert.execute(params![
                e.kind,
                qualified(path, &e.owner),
                robot
                    .as_deref()
                    .or(snippet.as_deref())
                    .or(php.as_deref())
                    .or(local.as_deref())
                    .or(reference.as_deref())
                    .unwrap_or(&e.target),
                path,
                e.line as i64,
                e.extra.to_string()
            ])?;
        }
        Ok(())
    }

    fn write_dependencies(
        &self,
        tx: &Transaction<'_>,
        relative: &str,
        path: &str,
        facts: &ParsedFile,
        source: &Source,
        returns: &evidence::ReturnIndex,
    ) -> Result<()> {
        let Self {
            root,
            paths,
            ts_paths,
            rust_modules,
            staging,
            ..
        } = self;
        let full_path = Path::new(path);
        for (line, module) in &facts.bash_imports {
            let path_from_caller = full_path.parent().unwrap_or(root).join(module);
            let target = path_from_caller.canonicalize().ok().filter(|p| p.is_file());
            import_edge(
                tx,
                path,
                target.as_deref().and_then(Path::to_str).unwrap_or(module),
                *line,
                &serde_json::json!({}),
                1,
            )?;
        }
        for site in &facts.ruby.imports {
            let (target, mut extra) = crate::parser::ruby::imports::resolve(
                root,
                relative,
                &site.form,
                &site.module,
                paths,
            );
            if site.deferred {
                extra["import_context"] = "deferred".into();
            }
            import_edge(tx, path, &target, site.line, &extra, 1)?;
        }
        self.write_syntax_edges(tx, relative, path, facts, source.language)?;
        for (line, module) in &facts.cfamily.imports {
            edge(tx, "IMPORTS_FROM", path, module, path, *line, None)?;
        }
        for (line, table) in &facts.sql.tables {
            edge(tx, "IMPORTS_FROM", path, table, path, *line, None)?;
        }
        for (line, module) in &facts.go.imports {
            let target = crate::parser::go::package_dir(root, relative, module, paths);
            let extra = if target.is_some() {
                serde_json::json!({"import_scope":"package"})
            } else {
                serde_json::json!({})
            };
            import_edge(
                tx,
                path,
                target.as_deref().unwrap_or(module),
                *line,
                &extra,
                1,
            )?;
        }
        self.write_script_imports(tx, relative, path, &facts.typescript.imports)?;
        let script_targets = if typescript::script(source.language) {
            self.script_import_targets(relative, facts)?
        } else {
            BTreeMap::new()
        };
        for (caller, name, line) in &facts.typescript.references {
            let target = if facts
                .symbols
                .iter()
                .any(|s| s.name == *name && !s.name.contains('.'))
            {
                qualified(path, name)
            } else if let Some((_, target)) = script_targets.get(name) {
                target.clone()
            } else if let Some(binding) = facts.imports.iter().find(|b| b.local == *name) {
                import_target(relative, &binding.module, source.language, paths)
                    .or_else(|| ts_paths.resolve(relative, &binding.module, |p| paths.contains(p)))
                    .map(|f| qualified(&root.join(f).to_string_lossy(), &binding.imported))
                    .unwrap_or_else(|| name.clone())
            } else {
                continue;
            };
            edge(
                tx,
                "REFERENCES",
                &qualified(path, caller),
                &target,
                path,
                *line,
                None,
            )?;
        }
        let cargo = (source.language == "rust")
            .then(|| imports::rust::Project::load(root, full_path, rust_modules))
            .flatten();
        for ((line, module), &occurrences) in &source.imports {
            let target = if source.language == "rust" {
                cargo
                    .as_ref()
                    .and_then(|project| project.resolve(module))
                    .map(|p| p.to_string_lossy().into_owned())
            } else {
                import_target(relative, module, source.language, paths)
                    .or_else(|| ts_paths.resolve(relative, module, |p| paths.contains(p)))
                    .map(|p| root.join(p).to_string_lossy().into_owned())
            }
            .unwrap_or_else(|| module.clone());
            let extra = source
                .import_details
                .extra(root, relative, module, &target, *line, paths);
            import_edge(tx, path, &target, *line, &extra, occurrences)?;
        }
        for (kind, from, to, line) in
            source
                .extra_edges
                .rows(root, relative, facts, paths, cargo.as_ref())
        {
            if kind == "IMPORTS_FROM" {
                let extra = source
                    .import_details
                    .extra(root, relative, "", &to, line, paths);
                import_edge(tx, &from, &to, line, &extra, 1)?;
            } else {
                edge(tx, kind, &from, &to, path, line, None)?;
            }
        }
        let evidence = evidence::CallEvidence::new(root, relative, facts, source, paths, returns);
        let mut write_call=tx.prepare_cached("INSERT INTO imported(kind,source,target,path,line,resolution,extra,occurrences) VALUES('CALLS',?,?,?,?,?,?,?)
            ON CONFLICT DO UPDATE SET extra=excluded.extra,occurrences=occurrences+excluded.occurrences")?;
        let rust_target = |raw: &str| {
            if source.language != "rust" {
                return None;
            }
            source
                .extra_edges
                .rust_scoped(raw, cargo.as_ref(), path)
                .or_else(|| source.extra_edges.rust_imported_call(raw, cargo.as_ref()))
        };
        let constructors = typescript::constructor_sites(facts);
        let repeated = facts.go.repeated_offsets(&facts.calls);
        let mut resolved = Vec::new();
        // Brief reviews expose the first callers and tests in parser order.
        let mut stmt = staging.prepare_cached(
            "SELECT source,raw_target,line,target_file,target,occurrences,property_read FROM call_sites WHERE source_file=? ORDER BY rowid",
        )?;
        let mut rows = stmt.query([relative])?;
        while let Some(row) = rows.next()? {
            // Oracle routine calls are stored as bare candidates and ranked during postprocessing.
            if source.language == "sql" {
                break;
            }
            let caller: String = row.get(0)?;
            let raw: String = row.get(1)?;
            let line = usize::try_from(row.get::<_, i64>(2)?)?;
            let file: String = row.get(3)?;
            let symbol: String = row.get(4)?;
            let target = script_targets
                .get(&raw)
                // A default import alias need not match the exported class name.
                .filter(|_| !constructors.contains(&(caller.as_str(), raw.as_str(), line)))
                .map(|(_, target)| target.clone())
                .or_else(|| rust_target(&raw))
                .unwrap_or_else(|| qualified(&root.join(&file).to_string_lossy(), &symbol));
            let mut extra = if row.get::<_, bool>(6)? {
                serde_json::json!({"python_property_read":true})
            } else {
                evidence.describe(&caller, &raw, line, Some((&file, &symbol)))
            };
            let mut emit = |extra: &serde_json::Value, occurrences: i64| {
                write_call.execute(params![
                    qualified(path, &caller),
                    target,
                    path,
                    line as i64,
                    "direct",
                    if extra.is_null() {
                        "{}".into()
                    } else {
                        extra.to_string()
                    },
                    occurrences
                ])
            };
            // The proof cache groups a line's calls, but distinct Go sites can have different bindings.
            if let Some(offsets) = repeated.get(&(caller.as_str(), raw.as_str(), line)) {
                for offset in offsets {
                    extra["source_offset"] = serde_json::json!(offset);
                    emit(&extra, 1)?;
                }
            } else {
                emit(&extra, row.get(5)?)?;
            }
            resolved.push((caller, raw, line));
        }
        resolved.sort_unstable();
        for (index, call) in facts.calls.iter().enumerate() {
            if let Some(offset) = facts.syntax.rust_locals.get(&index) {
                let extra = serde_json::json!({"receiver_binding":"local","source_offset":offset});
                write_call.execute(params![
                    qualified(path, &call.caller),
                    call.callee,
                    path,
                    call.line as i64,
                    "unresolved",
                    extra.to_string(),
                    1
                ])?;
                continue;
            }
            let shadowed = facts.go.shadowed.get(&index);
            let site = (call.caller.as_str(), call.callee.as_str(), call.line);
            let lookup = |(caller, raw, line): &(String, String, usize)| {
                (caller.as_str(), raw.as_str(), *line).cmp(&site)
            };
            if shadowed.is_some() || resolved.binary_search_by(lookup).is_err() {
                if matches!(
                    facts.typescript.constructor_modules.get(&index),
                    Some(Some(_))
                ) && (call.callee.contains('.') || !script_targets.contains_key(&call.callee))
                {
                    // Never turn an unbound namespace member into a bare class lookup.
                    continue;
                }
                if let Some(target) = rust_target(&call.callee) {
                    let extra = evidence.describe(&call.caller, &call.callee, call.line, None);
                    write_call.execute(params![
                        qualified(path, &call.caller),
                        target,
                        path,
                        call.line as i64,
                        "direct",
                        if extra.is_null() {
                            "{}".to_owned()
                        } else {
                            extra.to_string()
                        },
                        1
                    ])?;
                    continue;
                }
                let claim = script_targets
                    .get(&call.callee)
                    .cloned()
                    .or_else(|| source.claimed_call(root, relative, call, facts, paths));
                let bare = claim
                    .as_ref()
                    .map(|(name, _)| name.as_str())
                    .unwrap_or_else(|| call.callee.rsplit('.').next().unwrap_or(&call.callee));
                let mut extra = match shadowed {
                    Some(offset) => {
                        serde_json::json!({"go_bare_call":false,"source_offset":offset})
                    }
                    None => evidence.describe(&call.caller, &call.callee, call.line, None),
                };
                if let Some(offset) = facts.go.repeated.get(&index) {
                    extra["source_offset"] = serde_json::json!(offset);
                }
                if let Some((_, target)) = &claim {
                    extra["claimed_endpoint"] = serde_json::json!(target);
                }
                let bare = if facts.syntax.custom_language.is_some()
                    || matches!(
                        source.language,
                        "xslt" | "r" | "rescript" | "notebook" | "powershell" | "vbnet" | "robot"
                    ) {
                    call.callee.as_str()
                } else {
                    extra["csharp_raw_target"].as_str().unwrap_or(bare)
                };
                write_call.execute(params![
                    qualified(path, &call.caller),
                    bare,
                    path,
                    call.line as i64,
                    "unresolved",
                    if extra.is_null() {
                        "{}".into()
                    } else {
                        extra.to_string()
                    },
                    1
                ])?;
            }
        }
        Ok(())
    }
}

fn write_symbols(
    tx: &Transaction<'_>,
    path: &str,
    facts: &ParsedFile,
    source: &Source,
    sha: &str,
    test_file: bool,
) -> Result<()> {
    let notebook = facts.syntax.notebook.as_ref();
    write_node(
        tx,
        path,
        notebook.map_or(source.language, |n| &n.kernel),
        sha,
        NodeRow {
            test_file,
            name: path,
            qualified: path,
            literal_symbol: None,
            kind: "File",
            parent: None,
            start: 1,
            end: notebook.map_or(source.lines, |n| n.lines),
            declaration: None,
            extra: Some(if !facts.syntax.file.is_null() {
                &facts.syntax.file
            } else {
                &facts.json.file
            }),
        },
    )?;
    let qualify_symbol = |name: &str| {
        if facts.syntax.custom_language.is_some() {
            format!("{path}::{name}")
        } else {
            qualified(path, name)
        }
    };
    for symbol in &facts.symbols {
        let lexical = facts.syntax.custom_names.get(&symbol.name);
        let qn = qualify_symbol(&symbol.name);
        let identity = semantic_base(&symbol.name);
        let (parent, name) = identity
            .rsplit_once('.')
            .map_or((None, identity), |(p, n)| (Some(p), n));
        let json = facts.json.paths.get(&symbol.name);
        let (parent, name) = if let Some(spelling) = lexical {
            (spelling.parent.as_deref(), spelling.name.as_str())
        } else if let Some(name) = facts.syntax.display_names.get(&symbol.name) {
            (
                facts
                    .syntax
                    .containers
                    .get(&symbol.name)
                    .filter(|_| source.language == "vbnet")
                    .map(String::as_str),
                name.as_str(),
            )
        } else if source.language == "nix" {
            (None, identity)
        } else if json.is_some() {
            (None, symbol.name.strip_prefix("json:").unwrap_or(name))
        } else {
            (parent, name)
        };
        let cc = facts
            .cfamily
            .declarations
            .iter()
            .find(|d| d.identity == symbol.name && d.start == symbol.start_line);
        let (parent, name) = cc.map_or((parent, name), |d| (d.parent.as_deref(), d.name.as_str()));
        let sql = facts.sql.declarations.get(&symbol.name);
        let (parent, name) = sql.map_or((parent, name), |d| (d.parent.as_deref(), d.name.as_str()));
        let ruby = facts.ruby.names.get(&symbol.name);
        let (parent, name) =
            ruby.map_or((parent, name), |r| (r.parent.as_deref(), r.name.as_str()));
        let syntax = facts.syntax.declarations.get(&symbol.name);
        let syntax_decl = syntax.map(|d| Declaration {
            params: d.params.clone(),
            doc: d.doc.clone(),
            decorators: d.decorators.clone(),
            modifiers: d
                .modifiers
                .clone()
                .or_else(|| (!d.decorators.is_empty()).then(|| d.decorators.join(","))),
            returns: d.returns.clone(),
        });
        let c_decl = cc.map(|d| Declaration {
            params: d.params.clone(),
            doc: d.doc.clone(),
            ..Default::default()
        });
        let details = source
            .declarations
            .get(&(symbol.start_line, name.to_owned()));
        let python = facts.python.definitions.get(&symbol.name);
        let go = facts.go.declarations.get(&symbol.name);
        let go_declaration = go.map(|d| Declaration {
            params: d.params.clone(),
            doc: d.doc.clone(),
            ..Default::default()
        });
        let enriched = python.map(|d| Declaration {
            params: d.params.clone(),
            returns: d.returns.clone(),
            modifiers: d.modifiers.clone(),
            decorators: d.decorators.clone(),
            doc: details.and_then(|s| s.doc.clone()),
        });
        write_node(
            tx,
            path,
            notebook
                .and_then(|n| n.languages.get(&symbol.name))
                .map_or(source.language, String::as_str),
            sha,
            NodeRow {
                test_file,
                name,
                qualified: &qn,
                literal_symbol: lexical.map(|n| match &n.parent {
                    Some(parent) => format!("{parent}.{}", n.name),
                    None => n.name.clone(),
                }),
                kind: &symbol.kind,
                parent,
                start: symbol.start_line,
                end: symbol.end_line,
                declaration: c_decl
                    .as_ref()
                    .or(go_declaration.as_ref())
                    .or(syntax_decl.as_ref())
                    .or(enriched.as_ref())
                    .or(details),
                extra: go
                    .map(|d| &d.extra)
                    .or_else(|| sql.map(|d| &d.extra))
                    .or_else(|| syntax.map(|d| &d.extra))
                    .or_else(|| json.map(|p| &p.extra))
                    .or_else(|| facts.typescript.kinds.get(&symbol.name)),
            },
        )?;
        let container = if let Some(r) = ruby {
            Some(r.container.as_str())
        } else if let Some(c) = cc {
            c.container.as_deref()
        } else {
            facts
                .syntax
                .containers
                .get(&symbol.name)
                .map(String::as_str)
                .or_else(|| json.and_then(|p| p.parent.as_deref()))
                .or_else(|| {
                    facts
                        .typescript
                        .containers
                        .get(&symbol.name)
                        .map(String::as_str)
                })
                .or(parent)
        }
        .filter(|p| {
            !(symbol.kind == "Class"
                && (source.language == "python"
                    || (source.language == "csharp"
                        && syntax.and_then(|d| d.extra["csharp_namespace"].as_str()) == Some(*p))))
        })
        .map(qualify_symbol)
        .unwrap_or_else(|| path.to_owned());
        if source.language != "rescript" || (parent.is_some() && symbol.kind != "Class") {
            edge(
                tx,
                "CONTAINS",
                &container,
                &qn,
                path,
                symbol.start_line,
                None,
            )?;
        }
        if let Some(bases) = facts.typescript.bases.get(&symbol.name) {
            for base in bases {
                edge(tx, "INHERITS", &qn, base, path, symbol.start_line, None)?;
            }
        }
        if let Some(d) = go {
            for base in &d.bases {
                edge(tx, "INHERITS", &qn, base, path, symbol.start_line, None)?;
            }
        }
        if let Some(def) = python
            && symbol.kind == "Class"
        {
            for base in &def.bases {
                edge(tx, "INHERITS", &qn, base, path, symbol.start_line, None)?;
            }
        }
    }
    Ok(())
}
