use crate::canonical::{index, postprocess::Level};
use anyhow::Result;
use rusqlite::Connection;
use std::fs;
use std::path::Path;

#[test]
fn inline_overloads_own_their_calls_and_event_edges() -> Result<()> {
    let file = crate::parser::parse_file(
        Path::new("Job.java"),
        "record Job(int x) { Job { check(x); } Job() { this(zero()); }
         void send(int x) { first(); } void send(String s) { publishEvent(new Notice()); } }",
    )?;
    let caller = |callee: &str| {
        file.calls
            .iter()
            .find(|call| call.callee == callee)
            .map(|call| call.caller.as_str())
    };
    assert_eq!(caller("check"), Some("Job.Job"));
    let explicit = caller("zero").unwrap();
    assert!(explicit.starts_with("Job.Job:S"));
    assert_eq!(
        file.syntax.declarations[explicit].params.as_deref(),
        Some("()")
    );
    assert_eq!(caller("first"), Some("Job.send"));
    let publisher = caller("publishEvent").unwrap();
    assert!(publisher.starts_with("Job.send:S"));
    assert!(
        file.syntax
            .edges
            .iter()
            .any(|edge| edge.kind == "PUBLISHES" && edge.owner == publisher)
    );
    Ok(())
}

#[test]
fn constructor_ids_survive_reorder_cache_loss_and_removal() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db_path = root.join(".code-review-graph/graph.db");
    let build = |body: &str, full| -> Result<Vec<(String, String)>> {
        fs::write(
            root.join("Point.java"),
            format!("record Point(int x) {{\n{body}\n}}"),
        )?;
        index(&root, &db_path, full, Level::Full, false)?;
        let db = Connection::open(&db_path)?;
        let mut query = db.prepare(
            "SELECT replace(n.qualified_name, n.file_path, ''), e.target_qualified
             FROM nodes n JOIN edges e ON e.source_qualified=n.qualified_name
             WHERE e.kind='CALLS' AND n.name='Point' AND n.parent_name='Point' ORDER BY 1",
        )?;
        Ok(query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    };
    let compact = "Point { validate(x); }";
    let explicit = "Point() { this(zero()); }";
    let original = build(&format!("{compact}\n{explicit}"), true)?;
    assert_eq!(original.len(), 2);
    assert_eq!(original[0], ("::Point.Point".into(), "validate".into()));
    assert_eq!(
        original[1],
        ("::Point.Point:S5f05b1e34808".into(), "zero".into())
    );
    fs::remove_file(db_path.with_extension("rust-cache"))?;
    assert_eq!(build(&format!("{explicit}\n{compact}"), false)?, original);
    assert_eq!(build(explicit, false)?, original[1..]);
    assert_eq!(build(&format!("{compact}\n{explicit}"), false)?, original);
    Ok(())
}

#[test]
fn forgetting_a_dependency_preserves_overload_ids_in_referrers() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db_path = root.join(".code-review-graph/graph.db");
    fs::write(root.join("Helper.java"), "class Helper {}")?;
    let id = || -> rusqlite::Result<String> {
        Connection::open(&db_path)?.query_row(
            "SELECT qualified_name FROM nodes WHERE name='send' AND params='(int x)'",
            [],
            |row| row.get(0),
        )
    };
    let first = "void send() {}";
    let second = "void send(int x) { new Helper(); }";
    for (full, body) in [
        (true, format!("{first}\n{second}")),
        (false, format!("{second}\n{first}")),
    ] {
        fs::write(root.join("Job.java"), format!("class Job {{\n{body}\n}}"))?;
        index(&root, &db_path, full, Level::Full, false)?;
    }
    let before = id()?;
    assert!(before.contains("::Job.send:S"));
    let report =
        crate::canonical::forget::run(&root, &db_path, &["Helper.java".into()], false, false)?;
    assert_eq!(report.reparsed, 1);
    assert_eq!(id()?, before);
    Ok(())
}

#[test]
fn ambiguous_calls_follow_a_surviving_signature_after_a_parameter_edit() -> Result<()> {
    let path = Path::new("Point.java");
    let parse = |body: &str, previous| {
        super::parse(
            path,
            &format!("class Point {{ {body} void run() {{ write(1); }} }}"),
            previous,
        )
    };
    let previous = |file: &crate::model::ParsedFile| {
        file.symbols
            .iter()
            .filter(|s| s.name.starts_with("Point.write"))
            .map(|s| super::Previous::from_symbol(s, &file.syntax.declarations[&s.name]))
            .collect()
    };
    let initial = parse("void write(int n) {} void write(String ö) {}", vec![])?;
    let call = initial.syntax.site("Point.run", "write", 1).unwrap();
    let id = "Point.write:Sb95c2e65428e";
    assert!(call.target.is_none());
    assert_eq!(
        call.extra["ambiguous_targets"],
        serde_json::json!(["Point.write", id])
    );
    let edited = parse(
        "void write(long n) {} void write(int n) {}",
        previous(&initial),
    )?;
    assert_eq!(
        edited.syntax.declarations[id].params.as_deref(),
        Some("(long n)")
    );
    let last = parse("void write(long n) {}", previous(&edited))?;
    let call = last.syntax.site("Point.run", "write", 1).unwrap();
    assert_eq!(call.target.as_deref(), Some(id));
    assert!(call.extra.get("ambiguous_targets").is_none());
    Ok(())
}

#[test]
fn record_components_respect_field_qualification_and_generic_parameters() -> Result<()> {
    let file = crate::parser::parse_file(
        Path::new("Job.java"),
        "record Job<T>(Worker worker, T value) {
            Job { worker.check(); }
            void run(Other worker) {
                worker.run();
                this.worker.run();
                value.run();
            }
        }
        class Worker { void check() {} void run() {} }
        class Other { void run() {} }",
    )?;
    let sites = &file.syntax;
    assert_eq!(sites.declarations["Job"].extra["java_kind"], "concrete");
    for (caller, method, line, target) in [
        ("Job.Job", "worker.check", 2, "Worker.check"),
        ("Job.run", "worker.run", 4, "Other.run"),
        ("Job.run", "worker.run", 5, "Worker.run"),
    ] {
        let site = sites.site(caller, method, line).unwrap();
        assert_eq!(site.target.as_deref(), Some(target));
    }
    let generic = sites.site("Job.run", "value.run", 6).unwrap();
    assert!(generic.target.is_none());
    assert!(generic.extra.get("receiver_type").is_none());
    Ok(())
}

#[test]
fn records_own_members_and_replace_compact_constructors_on_edit() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db_path = root.join(".code-review-graph/graph.db");
    let source = root.join("Point.java");
    fs::write(
        &source,
        "public record Point(int x, int y) implements Comparable<Point> {
            public Point { validate(x); }
            public int sum() { return add(x, y); }
            record Inner(String s) { String up() { return s.strip(); } }
        }",
    )?;
    index(&root, &db_path, true, Level::Full, false)?;
    let db = Connection::open(&db_path)?;
    let edges = || -> Result<Vec<String>> {
        let mut query = db.prepare(
            "SELECT kind || ' ' || replace(source_qualified, file_path, '') ||
                    ' -> ' || replace(target_qualified, file_path, '')
             FROM edges ORDER BY 1",
        )?;
        Ok(query
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    };
    let constructor_params = || -> rusqlite::Result<Option<String>> {
        db.query_row(
            "SELECT ctor.params FROM nodes ctor JOIN nodes owner
             ON owner.kind='Class' AND owner.name=ctor.parent_name
             WHERE ctor.kind='Function' AND ctor.name='Point' AND ctor.parent_name='Point'
             AND json_extract(ctor.extra,'$.java_constructor')=1",
            [],
            |r| r.get(0),
        )
    };
    assert_eq!(
        edges()?,
        [
            "CALLS ::Point.Inner.up -> strip",
            "CALLS ::Point.Point -> validate",
            "CALLS ::Point.sum -> add",
            "CONTAINS  -> ::Point",
            "CONTAINS ::Point -> ::Point.Inner",
            "CONTAINS ::Point -> ::Point.Point",
            "CONTAINS ::Point -> ::Point.sum",
            "CONTAINS ::Point.Inner -> ::Point.Inner.up",
            "INHERITS ::Point -> Comparable<Point>",
        ]
    );
    assert_eq!(constructor_params()?, None);
    let receiver: String = db.query_row(
        "SELECT json_extract(extra,'$.receiver_type') FROM edges WHERE target_qualified='strip'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(receiver, "String");

    fs::write(
        &source,
        "public record Point(int x) {
            public Point(int x) { this.x = normalize(x); }
        }",
    )?;
    index(&root, &db_path, false, Level::Full, false)?;
    assert_eq!(constructor_params()?.as_deref(), Some("(int x)"));
    assert_eq!(
        edges()?,
        [
            "CALLS ::Point.Point -> normalize",
            "CONTAINS  -> ::Point",
            "CONTAINS ::Point -> ::Point.Point",
        ]
    );
    Ok(())
}
