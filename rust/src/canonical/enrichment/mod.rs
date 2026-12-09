mod arguments;
mod branches;
mod budget;
mod mapping;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::{env, fs, process::Command};
use tree_sitter::{Node, Parser};

// Jedi 0.20 limits inference per syntax context for the lifetime of a Script.
const CONTEXT_LIMIT: usize = 300;

fn is_scope(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "function_definition" | "class_definition" | "lambda" | "module"
    )
}

fn contains(outer: Node<'_>, inner: Node<'_>) -> bool {
    outer.start_byte() <= inner.start_byte() && inner.end_byte() <= outer.end_byte()
}

fn receiver_at(root: Node<'_>, offset: usize) -> Option<Node<'_>> {
    root.named_descendant_for_byte_range(offset, offset + 1)?
        .parent()?
        .child_by_field_name("object")
}

struct Site {
    line: i64,
    method: String,
    receiver: String,
    filter_binding: bool,
}

fn binds(node: Node<'_>, receiver: &str, source: &[u8]) -> bool {
    if node.kind() == "identifier" {
        return node.utf8_text(source).ok() == Some(receiver);
    }
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .any(|n| binds(n, receiver, source))
}

fn in_comprehension_filter(site: Node<'_>, receiver: &str, source: &[u8]) -> bool {
    let mut ancestor = site.parent();
    while let Some(node) = ancestor {
        if node.kind() == "if_clause"
            && let Some(comp) = node.parent()
        {
            let mut cursor = comp.walk();
            return comp
                .named_children(&mut cursor)
                .take_while(|n| n.start_byte() < node.start_byte())
                .any(|n| {
                    n.kind() == "for_in_clause"
                        && n.child_by_field_name("left")
                            .is_some_and(|left| binds(left, receiver, source))
                });
        }
        if is_scope(node) {
            break;
        }
        ancestor = node.parent();
    }
    false
}

fn calls(
    node: Node<'_>,
    source: &[u8],
    names: &HashSet<String>,
    sites: &mut BTreeMap<usize, Site>,
) {
    if node.kind() == "call"
        && let Some(attr) = node
            .child_by_field_name("function")
            .filter(|n| n.kind() == "attribute")
        && let Some(receiver) = attr
            .child_by_field_name("object")
            .filter(|n| n.kind() == "identifier")
        && let Ok(receiver) = receiver.utf8_text(source)
        && !matches!(receiver, "self" | "cls" | "super")
        && !receiver.starts_with(char::is_uppercase)
        && let Some(name) = attr.child_by_field_name("attribute")
        && let Ok(method) = name.utf8_text(source)
        && names.contains(method)
    {
        sites.insert(
            name.start_byte(),
            Site {
                line: name.start_position().row as i64 + 1,
                method: method.to_owned(),
                receiver: receiver.to_owned(),
                filter_binding: in_comprehension_filter(node, receiver, source),
            },
        );
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        calls(child, source, names, sites);
    }
}

fn declaration<'a>(file: &Path, dotted: &'a str) -> Option<&'a str> {
    let path = file.with_extension("");
    let mut segments = path.iter().filter_map(OsStr::to_str).collect::<Vec<_>>();
    if segments.last() == Some(&"__init__") {
        segments.pop();
    }
    (0..segments.len()).find_map(|i| {
        dotted
            .strip_prefix(&segments[i..].join("."))?
            .strip_prefix('.')
    })
}

fn caller(db: &Connection, source: &str, site: &Site) -> Result<String> {
    Ok(db.query_row("SELECT qualified_name FROM nodes WHERE file_path=?1 AND kind IN ('Function','Test') AND ?2 BETWEEN line_start AND line_end ORDER BY line_end-line_start LIMIT 1",
        params![source,site.line], |r| r.get::<_,String>(0)).optional()?.unwrap_or_else(||source.to_owned()))
}

enum Existing {
    Bound,
    Bare(i64),
    Missing,
}

fn existing(db: &Connection, caller: &str, site: &Site) -> Result<Existing> {
    let mut statement = db.prepare_cached("SELECT id,target_qualified,json_extract(extra,'$.bare_call_target') FROM edges WHERE kind='CALLS' AND source_qualified=? AND line=?")?;
    let mut rows = statement.query(params![caller, site.line])?;
    let mut bare = None;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        // Materialization can bind a bare call before this pass. Upstream
        // enriches it before that fallback and records the resolver it used.
        if row.get::<_, Option<String>>(2)?.as_deref() == Some(site.method.as_str()) {
            bare.get_or_insert(row.get::<_, i64>(0)?);
            continue;
        }
        if name
            .rsplit_once("::")
            .is_some_and(|(_, n)| n.rsplit('.').next() == Some(&site.method))
        {
            return Ok(Existing::Bound);
        }
        if name == site.method && bare.is_none() {
            bare = Some(row.get::<_, i64>(0)?);
        }
    }
    Ok(bare.map_or(Existing::Missing, Existing::Bare))
}

fn refine(db: &Connection, source: &str, site: &Site, target: &str) -> Result<Option<bool>> {
    let caller = caller(db, source, site)?;
    let state = existing(db, &caller, site)?;
    if matches!(state, Existing::Bound) {
        return Ok(None);
    }
    if let Existing::Bare(id) = state {
        db.execute("UPDATE edges SET target_qualified=?1, extra=json_set(json_remove(coalesce(extra,'{}'),'$.bare_call_target'),'$.call_resolution','jedi'), target_resolution='direct' WHERE id=?2", params![target,id])?;
    } else {
        db.execute("INSERT INTO edges(kind,source_qualified,target_qualified,file_path,line,extra,target_resolution,updated_at) VALUES ('CALLS',?1,?2,?3,?4,'{\"call_resolution\":\"jedi\"}','direct',unixepoch('subsec'))",params![caller,target,source,site.line])?;
    }
    Ok(Some(matches!(state, Existing::Bare(_))))
}

fn analyze(db: &Connection, root: &Path, binary: &Path, full: bool) -> Result<Value> {
    let sql = if full {
        "SELECT file_path FROM nodes WHERE kind='File' AND file_path GLOB '*.py' AND NOT is_test"
    } else {
        "SELECT file_path FROM nodes JOIN affected ON file_path=file WHERE kind='File' AND file_path GLOB '*.py' AND NOT is_test"
    };
    let names = db
        .prepare("SELECT DISTINCT name FROM nodes WHERE kind IN ('Function','Test')")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<HashSet<String>>>()?;
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_python::LANGUAGE.into())?;
    let mut pending = BTreeMap::new();
    let mut had_candidates = false;
    let mut stmt = db.prepare(sql)?;
    for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let path = PathBuf::from(row?);
        let Ok(source) = fs::read(&path) else {
            continue;
        };
        if let Some(tree) = parser.parse(&source, None) {
            let mut sites = BTreeMap::new();
            calls(tree.root_node(), &source, &names, &mut sites);
            if sites.is_empty() {
                continue;
            }
            had_candidates = true;
            let src = path.to_str().context("non-UTF-8 source path")?;
            let mut pending_sites = BTreeMap::new();
            for (offset, site) in sites {
                if !matches!(
                    existing(db, &caller(db, src, &site)?, &site)?,
                    Existing::Bound
                ) {
                    pending_sites.insert(offset, site);
                }
            }
            let mut sites = pending_sites;
            let syntax = tree.root_node();
            let bindings = branches::Bindings::new(syntax, &source);
            let mut blocked = budget::unavailable(syntax, &source, &sites);
            blocked.extend(mapping::unavailable(syntax, &source, &sites, &bindings));
            sites.retain(|offset, _| {
                !blocked.contains(offset)
                    && !receiver_at(syntax, *offset).is_some_and(|n| bindings.blocks_receiver(n))
            });
            if !sites.is_empty() {
                pending.insert(path.strip_prefix(root)?.to_owned(), sites);
            }
        }
    }
    if !had_candidates {
        return Ok(json!({"resolved":0,"files":0}));
    }
    if pending.is_empty() {
        return Ok(json!({"resolved":0,"refined":0,"files":0,"errors":0}));
    }
    let temp = tempfile::tempdir()?;
    // Use an explicit empty config and skip interpreter discovery on reviewed projects.
    let config = temp.path().join("pyrefly.toml");
    fs::write(&config, "")?;
    let mut resolved = 0;
    let mut refined = 0;
    let mut changed = HashSet::new();
    let mut errors = 0;
    let files = pending.keys().collect::<Vec<_>>();
    for (batch, files) in files.chunks(64).enumerate() {
        let report = temp.path().join(batch.to_string());
        let status = Command::new(binary)
            .current_dir(root)
            .args([
                "check",
                "--skip-interpreter-query",
                "--preset",
                "off",
                "--check-unannotated-defs=true",
                "--infer-return-types",
                "checked",
                "--config",
            ])
            .arg(&config)
            .arg("--search-path")
            .arg(root)
            .arg("--report-glean")
            .arg(&report)
            .arg("--")
            .args(files)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if !status.success() && !report.is_dir() {
            errors += files.len();
            continue;
        }
        for entry in fs::read_dir(report)? {
            let data: Vec<Value> = serde_json::from_reader(fs::File::open(entry?.path())?)?;
            let facts = data
                .iter()
                .find(|v| v["predicate"] == "python.xrefs.XRefsByFile.1")
                .and_then(|v| v["facts"].as_array())
                .context("missing native Python cross-references")?;
            for fact in facts {
                let key = &fact["key"];
                let rel = Path::new(key["file"]["key"].as_str().unwrap_or_default());
                let Some(sites) = pending.get(rel) else {
                    continue;
                };
                let absolute = root.join(rel);
                let src = absolute.to_str().context("non-UTF-8 source path")?;
                for xref in key["xrefs"].as_array().into_iter().flatten() {
                    let Some(site) = xref["source"]["start"]
                        .as_u64()
                        .and_then(|n| sites.get(&(n as usize)))
                    else {
                        continue;
                    };
                    // Jedi looks up a comprehension filter receiver in the surrounding scope.
                    // Its element expression sees the iteration variable as usual.
                    if site.filter_binding {
                        continue;
                    }
                    let dst = &xref["target"];
                    let Some(file) = dst["file"]["key"].as_str().map(Path::new) else {
                        continue;
                    };
                    let Some(symbol) = dst["name"]["key"]
                        .as_str()
                        .and_then(|d| declaration(file, d))
                    else {
                        continue;
                    };
                    let symbol = symbol.rsplit(".<locals>.").next().unwrap_or(symbol);
                    if symbol.rsplit('.').next() != Some(&site.method) {
                        continue;
                    }
                    let target = format!("{}::{symbol}", root.join(file).display());
                    let exists: bool = db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM nodes WHERE qualified_name=?)",
                        [&target],
                        |r| r.get(0),
                    )?;
                    if exists && let Some(was_bare) = refine(db, src, site, &target)? {
                        resolved += 1;
                        refined += usize::from(was_bare);
                        changed.insert(rel.to_owned());
                    }
                }
            }
        }
    }
    let arguments = arguments::Arguments::read(db, &mut parser)?;
    for (rel, sites) in &pending {
        let source = root.join(rel);
        let src = source.to_str().context("non-UTF-8 source path")?;
        for site in sites.values() {
            let enclosing = caller(db, src, site)?;
            if let Some(target) = arguments.method(
                &enclosing,
                &site.receiver,
                &site.method,
                site.filter_binding,
            ) && let Some(was_bare) = refine(db, src, site, &target)?
            {
                resolved += 1;
                refined += usize::from(was_bare);
                changed.insert(rel.to_owned());
            }
        }
    }
    Ok(json!({"resolved":resolved,"refined":refined,"files":changed.len(),"errors":errors}))
}

pub(super) fn run(
    db: &Connection,
    root: &Path,
    full: bool,
    requested: Option<bool>,
) -> Result<Value> {
    let reason = if env::var("CRG_DISABLE_ENRICHMENT").as_deref() == Ok("1") {
        Some("disabled via CRG_DISABLE_ENRICHMENT")
    } else if !requested.unwrap_or_else(|| env::var("CRG_ENABLE_ENRICHMENT").as_deref() == Ok("1"))
    {
        Some("not requested")
    } else {
        None
    };
    if let Some(reason) = reason {
        return Ok(json!({"skipped":true,"reason":reason}));
    }
    let exe = format!("pyrefly{}", env::consts::EXE_SUFFIX);
    let Some(binary) = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|dir| dir.join(&exe))
        .find(|p| p.is_file())
    else {
        return Ok(json!({"skipped":true,"reason":"jedi not installed"}));
    };
    db.execute_batch("SAVEPOINT python_enrichment")?;
    let result = analyze(db, root, &binary, full);
    if result.is_err() {
        db.execute_batch("ROLLBACK TO python_enrichment")?;
    }
    db.execute_batch("RELEASE python_enrichment")?;
    Ok(result.unwrap_or(Value::Null))
}
