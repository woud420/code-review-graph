mod aop;
mod claims;
mod communities;

pub fn igraph_available() -> bool {
    communities::available()
}
mod cpp;
pub(super) mod flow_changes;
mod flows;
pub use flows::{RemovedFlowNode, conventional_entry, removed_flow_scores};
pub use patterns::security_sensitive;
mod fts;
mod java;
mod patterns;
mod rescript;
mod rust;
mod spring_events;

use anyhow::Result;
use rusqlite::{Transaction, params};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    None,
    Minimal,
    Full,
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    #[serde(skip)]
    pub scoped_calls_resolved: usize,
    pub spring: java::Counts,
    pub temporal: java::Counts,
    pub hcl: super::hcl::Counts,
    #[serde(skip)]
    pub python: Option<super::python_imports::Counts>,
    pub rescript: rescript::Summary,
    pub event: Option<spring_events::EventResolution>,
    pub aop: aop::Summary,
    pub timing: std::collections::BTreeMap<String, f64>,
    pub bare_edges_resolved: usize,
    #[serde(skip)]
    pub bare_test_sources_resolved: usize,
    pub cpp_scoped_edges_resolved: usize,
    pub signatures_computed: usize,
    pub fts_indexed: usize,
    pub fts_delta: Option<(usize, usize)>,
    pub flows_detected: usize,
    pub communities_detected: usize,
}

struct Node {
    id: i64,
    name: String,
    kind: String,
    qn: String,
    file: String,
    language: String,
    parent: Option<String>,
    test: bool,
    extra: Value,
}

struct Edge {
    kind: String,
    src: String,
    dst: String,
}

fn nodes(tx: &rusqlite::Connection) -> Result<Vec<Node>> {
    Ok(tx.prepare("SELECT id,name,kind,qualified_name,file_path,coalesce(language,''),parent_name,is_test,extra FROM nodes ORDER BY id")?
        .query_map([],|r| Ok(Node{id:r.get(0)?,name:r.get(1)?,kind:r.get(2)?,qn:r.get(3)?,file:r.get(4)?,language:r.get(5)?,parent:r.get(6)?,
            test:r.get::<_,Option<bool>>(7)?.unwrap_or(false),extra:serde_json::from_str(&r.get::<_,Option<String>>(8)?.unwrap_or_default()).unwrap_or(Value::Null)}))?
        .collect::<rusqlite::Result<_>>()?)
}

fn edges(tx: &rusqlite::Connection) -> Result<Vec<Edge>> {
    Ok(tx
        .prepare("SELECT kind,source_qualified,target_qualified FROM edges ORDER BY kind,source_qualified,target_qualified,file_path,line")?
        .query_map([], |r| {
            Ok(Edge {
                kind: r.get(0)?,
                src: r.get(1)?,
                dst: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

// Borrow SQLite's text while retaining the column diagnostics from Row::get::<_, String>.
fn edge_text<'a>(row: &'a rusqlite::Row<'_>, index: usize) -> rusqlite::Result<&'a str> {
    let value = row.get_ref(index)?;
    match value {
        rusqlite::types::ValueRef::Text(bytes) => {
            std::str::from_utf8(bytes).map_err(|error| rusqlite::Error::Utf8Error(index, error))
        }
        _ => Err(rusqlite::Error::InvalidColumnType(
            index,
            row.as_ref().column_name(index)?.to_owned(),
            value.data_type(),
        )),
    }
}

fn resolve_bare(tx: &Transaction<'_>, nodes: &[Node]) -> Result<(usize, usize)> {
    let mut names: HashMap<&str, Vec<&Node>> = HashMap::new();
    for node in nodes {
        if node.kind != "File" {
            names.entry(&node.name).or_default().push(node);
        }
    }
    let mut imports: HashMap<String, HashSet<String>> = HashMap::new();
    let mut packages: HashMap<String, HashSet<String>> = HashMap::new();
    let mut stmt = tx.prepare("SELECT file_path,target_qualified,json_extract(extra,'$.import_scope') FROM edges WHERE kind='IMPORTS_FROM'")?;
    for row in stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })? {
        let (file, target, scope) = row?;
        if scope.as_deref() == Some("package") {
            packages.entry(file).or_default().insert(target);
        } else {
            imports.entry(file).or_default().insert(target);
        }
    }
    let (mut call_targets, mut test_sources) = (0, 0);
    for (kind, endpoint, raw_key, updated) in [
        (
            "CALLS",
            "target_qualified",
            "bare_call_target",
            &mut call_targets,
        ),
        (
            "TESTED_BY",
            "source_qualified",
            "bare_tested_by_source",
            &mut test_sources,
        ),
    ] {
        let query = format!(
            "SELECT id,{endpoint},file_path,coalesce(extra,'{{}}') AS extra,CASE kind WHEN 'CALLS' THEN source_qualified ELSE target_qualified END FROM edges WHERE kind=? AND instr({endpoint},'::')=0 ORDER BY id"
        );
        let mut stmt = tx.prepare(&query)?;
        let mut rows = stmt.query([kind])?;
        let mut updates = Vec::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let name = edge_text(row, 1)?;
            let file = edge_text(row, 2)?;
            let raw = edge_text(row, 3)?;
            let caller = edge_text(row, 4)?;
            if raw == "{}" && !names.contains_key(name) {
                continue;
            }
            let mut extra: Value = serde_json::from_str(raw)?;
            // Bare Go calls require package and scope evidence from the private index.
            if file.ends_with(".go") && extra.get("receiver").is_none() {
                continue;
            }
            let lookup = if name == "new" && extra["receiver_constant"] == true {
                "initialize"
            } else {
                name
            };
            let Some(options) = names.get(lookup) else {
                continue;
            };
            if !extra.is_object()
                || [
                    "ambiguous_targets",
                    "unresolved_targets",
                    "claimed_endpoint",
                ]
                .iter()
                .any(|k| extra.get(k).is_some())
            {
                continue;
            }
            let binding = extra["receiver_binding"].as_str();
            let ruby_class = if file.ends_with(".rb") && extra["receiver_constant"] == true {
                extra["receiver_class"].as_str().and_then(|name| {
                    extra["receiver_scopes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(|scope| format!("{scope}.{name}"))
                        .chain(std::iter::once(name.to_owned()))
                        .find(|key| {
                            options
                                .iter()
                                .any(|n| n.language == "ruby" && n.parent.as_ref() == Some(key))
                        })
                })
            } else {
                None
            };
            let php_owner = file
                .ends_with(".php")
                .then(|| {
                    caller
                        .split_once("::")?
                        .1
                        .rsplit_once('.')
                        .map(|(owner, _)| owner)
                })
                .flatten();
            let php_own_method = php_owner.and_then(|o| {
                options
                    .iter()
                    .find(|n| n.file == file && n.parent.as_deref() == Some(o))
            });

            let matches = options
                .iter()
                .filter(|n| {
                    let receiver_file = extra["receiver_module"]
                        .as_str()
                        .or_else(|| extra["receiver_class_file"].as_str());
                    let supported = (ruby_class.is_some() && n.language == "ruby")
                        || n.file == file
                        || imports
                            .get(file)
                            .is_some_and(|files| files.contains(&n.file))
                        || packages.get(file).is_some_and(|dirs| {
                            std::path::Path::new(&n.file)
                                .parent()
                                .and_then(|p| p.to_str())
                                .is_some_and(|dir| dirs.contains(dir))
                        })
                        || receiver_file == Some(&n.file);
                    supported
                        && match binding {
                            Some("class") => {
                                n.parent.as_deref()
                                    == ruby_class
                                        .as_deref()
                                        .or_else(|| extra["receiver_class"].as_str())
                                        .or_else(|| extra["receiver_type"].as_str())
                            }
                            Some("module") => receiver_file == Some(&n.file) && n.parent.is_none(),
                            Some(_) => false,
                            None if file.ends_with(".php") && extra["receiver"].is_string() => {
                                match (extra["receiver"].as_str(), extra["receiver_type"].as_str())
                                {
                                    (_, Some(ty)) => n.parent.as_deref() == ty.rsplit('\\').next(),
                                    (Some("$this"), _) => {
                                        php_own_method.is_none_or(|owner| n.qn == owner.qn)
                                    }
                                    _ => php_own_method.is_none_or(|owner| n.qn != owner.qn),
                                }
                            }
                            None if file.ends_with(".rs") => {
                                let unknown = extra["receiver"].as_str().is_some_and(|r| {
                                    !r.is_empty()
                                        && !matches!(
                                            r,
                                            "self" | "this" | "$this" | "super" | "base"
                                        )
                                }) && extra.get("receiver_type").is_none();
                                !unknown || n.parent.is_none()
                            }
                            None => {
                                file.ends_with(".go")
                                    || (n.language == "sql" && n.file == file)
                                    || (file.ends_with(".ipynb") && n.file == file)
                                    || extra.get("member_call").is_some()
                                    || extra.get("receiver").is_none()
                                        && extra.get("receiver_form").is_none()
                            }
                        }
                })
                .map(|n| n.qn.as_str())
                .collect::<std::collections::BTreeSet<_>>();
            if matches.is_empty() {
                continue;
            }
            extra[raw_key] = Value::String(name.to_owned());
            if matches.len() == 1 {
                updates.push((matches.first().unwrap().to_string(), extra.to_string(), id));
                *updated += 1;
            } else {
                extra["ambiguous_target_count"] = Value::from(matches.len());
                extra["ambiguous_targets_truncated"] = Value::from(matches.len() > 20);
                extra["ambiguous_targets"] =
                    serde_json::json!(matches.into_iter().take(20).collect::<Vec<_>>());
                updates.push((name.to_owned(), extra.to_string(), id));
            }
        }
        // Mutate the endpoints only after the scan that selected them has finished.
        let mut write = tx.prepare(&format!("UPDATE edges SET {endpoint}=?,extra=? WHERE id=?"))?;
        for (target, extra, id) in updates {
            write.execute(params![target, extra, id])?;
        }
    }
    Ok((call_targets, test_sources))
}

fn stored_root(db: &rusqlite::Connection) -> Result<Option<PathBuf>> {
    Ok(super::metadata(db, "repo_root")?.map(PathBuf::from))
}

pub fn process(tx: &Transaction<'_>, level: Level, full: bool) -> Result<Report> {
    process_with_root(tx, stored_root(tx)?.as_deref(), level, full)
}

pub(super) fn process_with_root(
    tx: &Transaction<'_>,
    root: Option<&Path>,
    level: Level,
    full: bool,
) -> Result<Report> {
    let stages = Stages {
        resolve: level != Level::None,
        fts: level != Level::None,
        flows: level == Level::Full,
        communities: level == Level::Full,
    };
    let report = compute(tx, root, stages, full)?;
    if level == Level::Full {
        tx.execute_batch("INSERT OR REPLACE INTO metadata VALUES('postprocess_level','full');
            INSERT OR REPLACE INTO metadata VALUES('last_postprocessed_at',strftime('%Y-%m-%dT%H:%M:%S','now','localtime'))")?;
    }
    if level != Level::None {
        super::set_metadata(tx, "build_state", "complete")?;
    }
    Ok(report)
}

struct Stages {
    resolve: bool,
    fts: bool,
    flows: bool,
    communities: bool,
}

fn java_changed(tx: &Transaction<'_>, full: bool) -> Result<bool> {
    if full {
        return Ok(true);
    }
    let changes = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM temp.sqlite_schema WHERE name='original_changes')",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    Ok(changes
        && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM original_changes WHERE lower(file) GLOB '*.java')",
            [],
            |row| row.get::<_, bool>(0),
        )?)
}

fn compute(
    tx: &Transaction<'_>,
    root: Option<&Path>,
    stages: Stages,
    full: bool,
) -> Result<Report> {
    let mut report = Report {
        rescript: rescript::resolve(tx)?,
        ..Report::default()
    };
    (report.spring, report.temporal) = java::resolve_framework_calls(tx)?;
    if java_changed(tx, full)? {
        report.aop = aop::resolve(tx)?;
        report.event = Some(spring_events::resolve(tx)?);
    }
    report.temporal.files_indexed = java::files(tx)?;
    report.scoped_calls_resolved = rust::resolve(tx)?;
    let entities = if !stages.resolve {
        Vec::new()
    } else {
        nodes(tx)?
    };
    tx.execute_batch(
        "UPDATE edges SET extra=json_set(extra, '$.claimed_endpoint',target_qualified),
        target_qualified=substr(target_qualified,instr(target_qualified,'::')+2)
        WHERE kind='REFERENCES' AND instr(target_qualified,'::')>0
        AND NOT EXISTS (SELECT 1 FROM nodes WHERE qualified_name=edges.target_qualified)",
    )?;
    if stages.resolve {
        let (call_targets, test_sources) = resolve_bare(tx, &entities)?;
        report.bare_edges_resolved = call_targets + test_sources;
        report.bare_test_sources_resolved = test_sources;
        report.cpp_scoped_edges_resolved = cpp::scoped_calls(tx, &entities)?;
    }
    claims::settle(tx)?;
    tx.execute_batch(include_str!("../certainty.sql"))?;
    if !stages.resolve {
        return Ok(report);
    }
    let stage = std::time::Instant::now();
    report.signatures_computed=tx.execute("UPDATE nodes SET signature=substr(CASE kind WHEN 'Class' THEN 'class '||name WHEN 'Function' THEN 'def '||name||'('||coalesce(params,'')||')'||CASE WHEN coalesce(return_type,'')='' THEN '' ELSE ' -> '||return_type END WHEN 'Test' THEN 'def '||name||'('||coalesce(params,'')||')'||CASE WHEN coalesce(return_type,'')='' THEN '' ELSE ' -> '||return_type END ELSE name END,1,512) WHERE signature IS NULL",[])?;
    report
        .timing
        .insert("signatures_s".into(), stage.elapsed().as_secs_f64());
    if stages.fts {
        let stage = std::time::Instant::now();
        report.fts_delta = fts::sync(tx, entities.len(), full)?;
        report
            .timing
            .insert("fts_s".into(), stage.elapsed().as_secs_f64());
        report.fts_indexed = entities.len();
    }
    if stages.flows || stages.communities {
        let links = edges(tx)?;
        if stages.flows {
            let stage = std::time::Instant::now();
            let candidates = if full {
                None
            } else {
                flow_changes::retrace(tx)?
            };
            report.flows_detected = flows::store(tx, root, &entities, &links, candidates.as_ref())?;
            report
                .timing
                .insert("flows_s".into(), stage.elapsed().as_secs_f64());
        }
        if stages.communities {
            let stage = std::time::Instant::now();
            report.communities_detected = communities::store(tx, root, &entities, &links)?;
            report
                .timing
                .insert("communities_s".into(), stage.elapsed().as_secs_f64());
        }
    }
    Ok(report)
}

pub fn refresh_flows(tx: &Transaction<'_>) -> Result<usize> {
    flows::store(
        tx,
        stored_root(tx)?.as_deref(),
        &nodes(tx)?,
        &edges(tx)?,
        None,
    )
}

pub fn refresh_communities(tx: &Transaction<'_>) -> Result<usize> {
    communities::store(tx, stored_root(tx)?.as_deref(), &nodes(tx)?, &edges(tx)?)
}

pub struct StandaloneReport {
    pub embeddings: super::embeddings::Refresh,
    pub computed: Report,
    pub incomplete: bool,
    pub new_db: bool,
}

pub fn rerun(
    path: &Path,
    root: &Path,
    flows: bool,
    communities: bool,
    fts: bool,
    wait: bool,
) -> Result<StandaloneReport> {
    rerun_with_embeddings(path, root, flows, communities, fts, wait, None)
}

pub fn rerun_with_embeddings(
    path: &Path,
    root: &Path,
    flows: bool,
    communities: bool,
    fts: bool,
    wait: bool,
    request: Option<(&str, &str)>,
) -> Result<StandaloneReport> {
    use anyhow::{Context, ensure};
    super::ensure_writable(path)?;
    let dir = path.parent().context("missing graph directory")?;
    std::fs::create_dir_all(dir)?;
    let _lock = super::WriteLock::acquire(dir, wait)?;
    let mut db = rusqlite::Connection::open(path)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let new_db = tx.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table')",
        [],
        |r| r.get::<_, bool>(0),
    )?;
    if new_db {
        tx.execute_batch(include_str!("../schema.sql"))?;
        super::set_metadata(&tx, "schema_version", "15")?;
        super::set_metadata(&tx, "repo_root", root.to_str().context("non UTF-8 root")?)?;
    } else {
        super::database::verify_owner(&tx, root)?;
        super::database::migrate::upgrade(&tx, false)?;
        ensure!(
            super::metadata(&tx, "schema_version")?.as_deref() == Some("15"),
            "unsupported graph schema"
        );
    }
    let incomplete = super::metadata(&tx, "build_state")?.as_deref() == Some("in-progress");
    let computed = compute(
        &tx,
        Some(root),
        Stages {
            resolve: true,
            flows,
            communities,
            fts,
        },
        true,
    )?;
    tx.execute_batch("INSERT OR REPLACE INTO metadata VALUES('last_postprocessed_at',strftime('%Y-%m-%dT%H:%M:%S','now','localtime'))")?;
    if !incomplete {
        super::set_metadata(&tx, "build_state", "complete")?;
    }
    tx.commit()?;
    Ok(StandaloneReport {
        embeddings: super::embeddings::refresh(&mut db, request),
        computed,
        incomplete,
        new_db,
    })
}

// Match round(value, 4) on the original binary float without an intermediate
// multiplication that could turn a near tie into an exact tie.
fn round_score(value: f64) -> f64 {
    format!("{value:.4}").parse().expect("finite graph score")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn certainty_only_writes_changed_edges_and_checks_coverage_at_the_source() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        db.execute_batch(
            r#"INSERT INTO nodes(kind,name,qualified_name,file_path,updated_at)
               VALUES ('Function','run','p::run','p',0);
               INSERT INTO edges(kind,source_qualified,target_qualified,file_path,extra,updated_at) VALUES
               ('CALLS','caller','p::run','p','{"confidence":0.65}',0),
               ('TESTED_BY','p::run','external','p','{"scoped_resolved":true}',0),
               ('REFERENCES','caller','other','p','{"ambiguous_targets":[]}',0);"#,
        )?;
        let update = include_str!("../certainty.sql");
        assert_eq!(db.execute(update, [])?, 3);
        assert_eq!(db.execute(update, [])?, 0);
        let scores = || {
            db.query_row(
                "SELECT json_group_array(
                     json_array(target_resolution, confidence_tier, confidence) ORDER BY id
                 ) FROM edges",
                [],
                |r| r.get::<_, String>(0),
            )
        };
        assert_eq!(
            scores()?,
            r#"[["direct","EXTRACTED",0.65],[null,"INFERRED",0.8],["unresolved","AMBIGUOUS",0.4]]"#
        );
        db.execute("DELETE FROM nodes", [])?;
        assert_eq!(db.execute(update, [])?, 2);
        assert_eq!(
            scores()?,
            r#"[["unresolved","UNRESOLVED",0.2],[null,"UNRESOLVED",0.2],["unresolved","AMBIGUOUS",0.4]]"#
        );
        assert_eq!(db.execute(update, [])?, 0);
        db.execute("UPDATE edges SET extra=json_object('ambiguous_targets',json_array()) WHERE kind='CALLS'", [])?;
        assert_eq!(db.execute(update, [])?, 1);
        assert!(scores()?.starts_with(r#"[["unresolved","AMBIGUOUS",0.4]"#));
        db.execute("INSERT INTO nodes(kind,name,qualified_name,file_path,updated_at) VALUES ('Function','run','p::run','p',0)", [])?;
        assert_eq!(db.execute(update, [])?, 2);
        assert_eq!(
            scores()?,
            r#"[["direct","EXTRACTED",1.0],[null,"INFERRED",0.8],["unresolved","AMBIGUOUS",0.4]]"#
        );
        Ok(())
    }

    #[test]
    fn bare_candidates_keep_constructor_aliases_and_validate_unknown_edges() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("../schema.sql"))?;
        tx.execute_batch(
            r#"INSERT INTO nodes(kind,name,qualified_name,file_path,updated_at)
               VALUES ('Function','initialize','p.rb::Cart.initialize','p.rb',0);
               INSERT INTO edges(kind,source_qualified,target_qualified,file_path,extra,updated_at) VALUES
               ('CALLS','p.rb','missing','p.rb',NULL,0),
               ('CALLS','p.rb','new','p.rb','{"receiver_constant":true}',0);"#,
        )?;
        let entities = nodes(&tx)?;
        assert_eq!(resolve_bare(&tx, &entities)?, (1, 0));
        let target: String = tx.query_row(
            "SELECT target_qualified FROM edges WHERE json_extract(extra,'$.bare_call_target')='new'",
            [], |r| r.get(0),
        )?;
        assert_eq!(target, "p.rb::Cart.initialize");
        tx.execute(
            "UPDATE edges SET extra='{' WHERE target_qualified='missing'",
            [],
        )?;
        let error = resolve_bare(&tx, &entities).unwrap_err();
        assert!(error.is::<serde_json::Error>());
        tx.execute(
            "UPDATE edges SET extra=x'00' WHERE target_qualified='missing'",
            [],
        )?;
        let error = resolve_bare(&tx, &entities).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::InvalidColumnType(3, _, _))
        ));
        Ok(())
    }

    #[test]
    fn flow_callers_distinguish_test_nodes_from_test_files() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("../schema.sql"))?;
        tx.execute_batch(
            "INSERT INTO nodes(kind,name,qualified_name,file_path,language,is_test,updated_at) VALUES
             ('Test','spec','app.rb::spec','app.rb','ruby',1,0),
             ('Function','order','app.rb::order','app.rb','ruby',0,0),
             ('Function','price','app.rb::price','app.rb','ruby',0,0),
             ('Function','ship','app.rb::ship','app.rb','ruby',0,0),
             ('Function','helper','tests/helper.rb::helper','tests/helper.rb','ruby',0,0);
             INSERT INTO edges(kind,source_qualified,target_qualified,file_path,updated_at) VALUES
             ('CALLS','app.rb::spec','app.rb::order','app.rb',0),
             ('CALLS','tests/helper.rb::helper','app.rb::order','tests/helper.rb',0),
             ('CALLS','app.rb::order','app.rb::price','app.rb',0),
             ('CALLS','app.rb::price','app.rb::ship','app.rb',0);",
        )?;
        assert_eq!(refresh_flows(&tx)?, 1);
        let entry: String = tx.query_row("SELECT name FROM flows", [], |r| r.get(0))?;
        assert_eq!(entry, "order");
        Ok(())
    }

    #[test]
    fn bare_calls_and_test_coverage_resolve_only_with_import_evidence() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("../schema.sql"))?;
        tx.execute_batch(
            "INSERT INTO nodes(kind,name,qualified_name,file_path,updated_at) VALUES
            ('Function','run','pkg.py::run','pkg.py',0),
            ('Function','run','other.py::run','other.py',0),
            ('Test','test_run','test.py::test_run','test.py',0);
            INSERT INTO edges(kind,source_qualified,target_qualified,file_path,updated_at) VALUES
            ('IMPORTS_FROM','test.py','pkg.py','test.py',0),
            ('CALLS','test.py::test_run','run','test.py',0),
            ('TESTED_BY','run','test.py::test_run','test.py',0),
            ('CALLS','external.py','run','external.py',0)",
        )?;
        let report = process(&tx, Level::Minimal, true)?;
        assert_eq!(report.bare_edges_resolved, 2);
        assert_eq!(report.bare_test_sources_resolved, 1);
        let rows = tx
            .prepare(
                "SELECT kind,source_qualified,target_qualified,confidence_tier FROM edges
            WHERE kind!='IMPORTS_FROM' ORDER BY id",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(
            rows,
            [
                (
                    "CALLS".into(),
                    "test.py::test_run".into(),
                    "pkg.py::run".into(),
                    "INFERRED".into()
                ),
                (
                    "TESTED_BY".into(),
                    "pkg.py::run".into(),
                    "test.py::test_run".into(),
                    "INFERRED".into()
                ),
                (
                    "CALLS".into(),
                    "external.py".into(),
                    "run".into(),
                    "UNRESOLVED".into()
                ),
            ]
        );
        assert_eq!(process(&tx, Level::Minimal, true)?.bare_edges_resolved, 0);
        Ok(())
    }
}
