use anyhow::Result;
use code_review_graph_rs::{
    canonical::{index, postprocess::Level},
    graph::Graph,
};
use rusqlite::Connection;
use serde_json::Value;
use std::{fs, path::Path, process::Command};

#[test]
fn parameters_patterns_and_initializers_have_lexical_scope() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = root.join(".code-review-graph/graph.db");
    let source = r#"fn run() -> bool { true }
struct Handler { run: fn() -> bool }
fn argument(run: impl Fn()) { run(); }
fn nested(run: fn()) {
    let _ = || run();
    fn item() { use crate::run; run(); }
    run();
}
fn body(value: Option<fn() -> bool>, handler: Handler) {
    { let run = || run(); run(); } run();
    let _ = |run: fn()| run();
    let _ = |(run,): (fn(),)| run();
    if let Some(run) = value && run() { run(); } else { run(); }
    while let Some(run) = value { run(); break; }
    for run in value { run(); }
    match value { Some(run) if run() => run(), _ => run() };
    { let Handler { run: renamed } = handler; run(); renamed(); }
    { let Handler { ref run } = handler; run(); }
    let Some(run) = value else { run(); return; };
    run(); run();
}
fn raw(r#run: fn()) { run(); }
"#;
    fs::write(root.join("lib.rs"), source)?;
    index(&root, &db, true, Level::Full, false)?;
    let conn = Connection::open(&db)?;
    let direct = conn
        .prepare(
            "SELECT line FROM edges WHERE kind='CALLS' AND target_qualified=file_path||'::run'
         AND target_resolution='direct' ORDER BY line",
        )?
        .query_map([], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(direct, [6, 10, 13, 16, 17, 19]);
    let local = conn
        .prepare(
            "SELECT line, json_extract(extra,'$.source_offset') FROM edges
         WHERE kind='CALLS' AND target_qualified='run' AND confidence_tier='UNRESOLVED'
         AND json_extract(extra,'$.receiver_binding')='local' ORDER BY line, 2",
        )?
        .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let lines: Vec<_> = local
        .iter()
        .map(|&(line, offset)| {
            assert!(source[offset as usize..].starts_with("run()"));
            line
        })
        .collect();
    assert_eq!(
        lines,
        [3, 5, 7, 10, 11, 12, 13, 13, 14, 15, 16, 16, 18, 20, 20, 22]
    );
    let proof = Graph::open_existing(&db.with_extension("rust-cache"))?;
    let callers = proof.callers("lib.rs::run")?;
    assert_eq!(
        callers.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
        ["body", "item"]
    );
    Ok(())
}

fn invoke(root: &Path, args: &[&str]) -> Result<Value> {
    let output = Command::new(env!("CARGO_BIN_EXE_code-review-graph"))
        .env_clear()
        .env("HOME", root)
        .env("CRG_HOME", root.join("registry"))
        .args(args)
        .arg("--repo")
        .arg(root)
        .current_dir(root)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[test]
fn shadow_only_tests_never_become_callers_on_reindex() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = root.join(".code-review-graph/graph.db");
    for (step, shadowed) in [true, false, true].into_iter().enumerate() {
        let binding = if shadowed { "let execute = || {};" } else { "" };
        fs::write(
            root.join("lib.rs"),
            format!("fn execute() {{}}\n#[test]\nfn test_execute() {{ {binding} execute(); }}\n"),
        )?;
        let report = index(&root, &db, step == 0, Level::Full, false)?;
        assert_eq!(report.full, step == 0);
        let expected = usize::from(!shadowed);
        let proof = Graph::open_existing(&db.with_extension("rust-cache"))?;
        assert_eq!(proof.callers("lib.rs::execute")?.len(), expected);
        for pattern in ["callers_of", "tests_for"] {
            let result = invoke(&root, &["query", pattern, "execute"])?;
            assert_eq!(result["status"], "ok", "{result}");
            assert_eq!(result["result_count"], expected, "{pattern}: {result}");
        }
        let dead = invoke(&root, &["dead-code", "--json"])?;
        assert_eq!(
            dead.as_array()
                .unwrap()
                .iter()
                .any(|item| item["name"] == "execute"),
            shadowed,
            "{dead}"
        );
    }
    Ok(())
}
