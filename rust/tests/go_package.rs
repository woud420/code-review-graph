use anyhow::Result;
use code_review_graph_rs::{
    canonical::{index, postprocess::Level},
    graph::Graph,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn build(root: &Path, files: &[(&str, &str)]) -> Result<Connection> {
    for (file, source) in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, source)?;
    }
    let path = root.join(".code-review-graph/graph.db");
    index(root, &path, true, Level::Full, false)?;
    Ok(Connection::open(path)?)
}

fn query(root: &Path, pattern: &str, target: &str) -> Result<Value> {
    let out = Command::new(env!("CARGO_BIN_EXE_code-review-graph"))
        .env_clear()
        .env("HOME", root)
        .env("PATH", root.join("empty-bin"))
        .env("CRG_HOME", root.join("registry"))
        .args(["query", pattern, target, "--repo"])
        .arg(root)
        .current_dir(root)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let answer: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(answer["status"], "ok", "{answer}");
    Ok(answer)
}

fn calls(db: &Connection, root: &Path) -> Result<Vec<(i64, String, String)>> {
    let mut stmt = db.prepare(
        "SELECT line,replace(target_qualified,?1,''),confidence_tier
         FROM edges WHERE kind='CALLS' ORDER BY line,target_qualified",
    )?;
    let rows = stmt.query_map([format!("{}/", root.display())], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[test]
fn public_and_proof_calls_distinguish_package_local_and_test_helpers() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    build(
        &root,
        &[
            (
                "check.go",
                "package demo\nfunc Check() { assertEqual(); localHelper(); testHelper() }\nfunc localHelper() {}\n",
            ),
            ("assertions.go", "package demo\nfunc assertEqual() {}\n"),
            (
                "check_test.go",
                "package demo\nfunc TestCheck() { assertEqual(); testHelper() }\n",
            ),
            ("assertions_test.go", "package demo\nfunc testHelper() {}\n"),
        ],
    )?;
    let check = query(&root, "callees_of", "Check")?;
    let prefix = format!("{}/", root.display());
    let tiers = check["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| {
            let target = edge["target"].as_str().unwrap();
            (
                target.strip_prefix(&prefix).unwrap_or(target),
                edge["confidence_tier"].as_str().unwrap(),
            )
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        tiers,
        [
            ("assertions.go::assertEqual", "INFERRED"),
            ("check.go::localHelper", "EXTRACTED"),
            ("testHelper", "UNRESOLVED"),
        ]
        .into_iter()
        .collect()
    );
    for name in ["assertEqual", "testHelper"] {
        let tests = query(&root, "tests_for", name)?;
        assert_eq!(tests["result_count"], 1);
        assert_eq!(tests["results"][0]["name"], "TestCheck");
    }
    let graph = Graph::open_existing(&root.join(".code-review-graph/graph.rust-cache"))?;
    assert_eq!(graph.callers("assertions.go::assertEqual")?.len(), 2);
    assert_eq!(
        graph.callers("assertions_test.go::testHelper")?[0].name,
        "TestCheck"
    );
    Ok(())
}

#[test]
fn lexical_bindings_are_specific_to_scope_and_call_offset() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = build(
        &root,
        &[
            (
                "check.go",
                r#"package demo
func Param(Helper func()) { Helper() }
func Result() (Helper func()) { Helper(); return }
type T func()
func (Helper T) Check() { Helper() }
func Closure() { _ = func(Helper func()) { Helper() } }
func Group() { var (
Helper = func() {}
); Helper() }
func Convert() { type Helper string; _ = Helper("abc") }
func Range() { for _, Helper := range []func(){func(){}} { Helper() } }
func Init() { if Helper := func() {}; true { Helper() } }
func Receive(ch chan func()) { select { case Helper := <-ch: Helper() } }
func Switch(v any) { switch Helper := v.(type) { case func(): Helper() } }
func Generic[Helper ~int](v int) { _ = Helper(v) }
type Box[P ~int] struct{}
func (r Box[Helper]) Convert(v int) { _ = Helper(v) }
func Block() {
  { Helper := Helper(); Helper() }
  Helper()
}
func Local() {}
func SameFile(Local func()) { Local() }
"#,
            ),
            (
                "helper.go",
                "package demo\nfunc Helper() func() { return func() {} }\n",
            ),
        ],
    )?;
    let mut expected = [2, 3, 5, 6, 9, 10, 11, 12, 13, 14, 15, 17]
        .map(|line| (line, "Helper".to_owned(), "UNRESOLVED".to_owned()))
        .to_vec();
    expected.extend([
        (19, "helper.go::Helper".into(), "INFERRED".into()),
        (19, "Helper".into(), "UNRESOLVED".into()),
        (20, "helper.go::Helper".into(), "INFERRED".into()),
        (23, "Local".into(), "UNRESOLVED".into()),
    ]);
    assert_eq!(calls(&db, &root)?, expected);
    Ok(())
}

#[test]
fn directory_package_build_and_import_evidence_limit_bare_calls() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = build(
        &root,
        &[
            (
                "check.go",
                r#"package demo
import . "fmt"
import alias "other"
func Check() {
    differentDir(); differentPkg(); method(); class(); testOnly()
    platform(); arch(); combined(); modern(); legacy(); cgo()
    Exported(); alias(); unexported(); collision()
}
"#,
            ),
            ("sub/other.go", "package demo\nfunc differentDir() {}\n"),
            ("other.go", "package other\nfunc differentPkg() {}\n"),
            ("main_test.go", "package demo_test\nfunc testOnly() {}\n"),
            ("helper_linux.go", "package demo\nfunc platform() {}\n"),
            ("helper_amd64.go", "package demo\nfunc arch() {}\n"),
            (
                "helper_linux_amd64.go",
                "package demo\nfunc combined() {}\n",
            ),
            (
                "modern.go",
                "//go:build custom\n\npackage demo\nfunc modern() {}\n",
            ),
            (
                "legacy.go",
                "// +build custom\n\npackage demo\nfunc legacy() {}\n",
            ),
            ("native.go", "package demo\nimport \"C\"\nfunc cgo() {}\n"),
            ("decl.go", "package demo\nvar (\n collision = func(){}\n)\n"),
            (
                "helper.go",
                r#"package demo
type class int
func (class) method() {}
func Exported() {}
func alias() {}
func collision() {}
func unexported() {}
"#,
            ),
        ],
    )?;
    let rows = calls(&db, &root)?;
    assert_eq!(rows.len(), 15);
    for (_, target, tier) in rows {
        if target == "helper.go::unexported" {
            assert_eq!(tier, "INFERRED");
        } else {
            assert_eq!(tier, "UNRESOLVED", "{target}");
        }
    }
    assert_eq!(query(&root, "callers_of", "unexported")?["result_count"], 1);
    for symbol in ["differentDir", "method", "Exported"] {
        assert_eq!(
            query(&root, "callers_of", symbol)?["results"],
            json!([]),
            "{symbol}"
        );
    }
    Ok(())
}

#[test]
fn updates_reconsider_both_call_and_test_endpoints_without_source_edits() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = "package demo\nfunc Helper() {}\n";
    let db = build(
        &root,
        &[
            (
                "check_test.go",
                "package demo\nfunc TestCheck() { Helper() }\n",
            ),
            ("one.go", source),
        ],
    )?;
    let update = || {
        index(
            &root,
            &root.join(".code-review-graph/graph.db"),
            false,
            Level::Full,
            false,
        )
    };
    let assert_pair = |expected: &str, tier: &str| -> Result<()> {
        let actual: i64 = db.query_row(
            "SELECT count(*) FROM edges WHERE confidence_tier=?2 AND
            ((kind='CALLS' AND target_qualified=?1) OR (kind='TESTED_BY' AND source_qualified=?1))",
            (expected, tier),
            |r| r.get(0),
        )?;
        assert_eq!(actual, 2, "{expected}, {tier}");
        Ok(())
    };
    let one = format!("{}/one.go::Helper", root.display());
    let two = format!("{}/two.go::Helper", root.display());
    assert_pair(&one, "INFERRED")?;
    fs::write(root.join("two.go"), source)?;
    update()?;
    assert_pair("Helper", "AMBIGUOUS")?;
    let calls = query(&root, "callees_of", "TestCheck")?;
    assert_eq!(calls["results"][0]["candidates"], json!([one, two]));
    fs::write(root.join("one.go"), "package other\nfunc Helper() {}\n")?;
    update()?;
    assert_pair(&two, "INFERRED")?;
    fs::remove_file(root.join("two.go"))?;
    update()?;
    assert_pair("Helper", "UNRESOLVED")?;
    fs::write(root.join("two.go"), source)?;
    update()?;
    assert_pair(&two, "INFERRED")?;
    assert_eq!(
        query(&root, "tests_for", &two)?["results"][0]["name"],
        "TestCheck"
    );
    Ok(())
}

#[test]
fn exact_same_file_calls_survive_only_conditional_alternatives() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = build(
        &root,
        &[
            (
                "one.go",
                "package demo\nfunc Check() { Helper() }\nfunc Helper() {}\n",
            ),
            ("two.go", "package demo\nfunc Helper() {}\n"),
            (
                "x_linux.go",
                "package demo\nfunc Linux() { Platform() }\nfunc Platform() {}\n",
            ),
            (
                "x_windows.go",
                "package demo\nfunc Windows() { Platform() }\nfunc Platform() {}\n",
            ),
        ],
    )?;
    assert_eq!(
        calls(&db, &root)?,
        [
            (2, "x_linux.go::Platform".into(), "EXTRACTED".into()),
            (2, "x_windows.go::Platform".into(), "EXTRACTED".into()),
            (2, "Helper".into(), "AMBIGUOUS".into()),
        ]
    );
    Ok(())
}

#[test]
fn repeated_calls_preserve_byte_offsets_for_each_test_and_call_edge() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = "package demo\n// café\nfunc TestRun(){ Fn(); { Fn := func() {}; Fn() }; Fn(); ordinary() }\n";
    let db = build(
        &root,
        &[
            ("fn.go", "package demo\nfunc Fn() {}\nfunc ordinary() {}\n"),
            ("run_test.go", source),
        ],
    )?;
    let offsets = source
        .match_indices("Fn()")
        .map(|(offset, _)| offset as i64)
        .collect::<Vec<_>>();
    let check = |outside: &str| -> Result<()> {
        for kind in ["CALLS", "TESTED_BY"] {
            let mut stmt = db.prepare(
                "SELECT json_extract(extra,'$.source_offset'),confidence_tier
                FROM edges WHERE kind=?1 ORDER BY 1",
            )?;
            let rows = stmt
                .query_map([kind], |row| {
                    Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(
                rows,
                [
                    (None, "INFERRED".to_owned()),
                    (Some(offsets[0]), outside.to_owned()),
                    (Some(offsets[1]), "UNRESOLVED".to_owned()),
                    (Some(offsets[2]), outside.to_owned()),
                ],
                "{kind}"
            );
        }
        Ok(())
    };
    check("INFERRED")?;
    fs::write(root.join("fn.go"), "package demo\nfunc ordinary() {}\n")?;
    index(
        &root,
        &root.join(".code-review-graph/graph.db"),
        false,
        Level::Full,
        false,
    )?;
    check("UNRESOLVED")
}
