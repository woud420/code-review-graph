use crate::canonical::{index, postprocess::Level};
use anyhow::Result;
use rusqlite::Connection;
use std::fs;
use std::path::Path;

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
