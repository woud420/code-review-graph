use anyhow::Result;
use code_review_graph_rs::canonical::{index, postprocess::Level};
use rusqlite::Connection;
use std::{fs, path::Path, process::Command};

fn edges(root: &Path, kind: &str) -> Result<Vec<String>> {
    let db = Connection::open(root.join(".code-review-graph/graph.db"))?;
    let mut query = db.prepare(
        "SELECT replace(source_qualified,?1,''), replace(target_qualified,?1,''), line
         FROM edges WHERE kind=?2 ORDER BY 1,3,2",
    )?;
    let rows = query.query_map((format!("{}/", root.display()), kind), |row| {
        let source: String = row.get(0)?;
        let target: String = row.get(1)?;
        let line: i64 = row.get(2)?;
        Ok(format!("{source}@{line} -> {target}"))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[test]
fn constructors_keep_import_bindings_and_expression_owners() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    for (path, source) in [
        (
            "lib.ts",
            "export class Mailer { send() {} }\nexport class Box<T> {}\nexport default class Main {}",
        ),
        ("barrel.ts", "export { Mailer as Sender } from './lib'"),
        ("legacy.cjs", "class Legacy {}\nmodule.exports = { Legacy }"),
        (
            "common.js",
            "const { Legacy: L } = require('./legacy.cjs');\nfunction make() { return new L() }",
        ),
        (
            "app.ts",
            r#"import App, { Mailer as M, Box } from './lib';
import * as lib from './lib';
import { Sender } from './barrel';
export const app = new App();
function opts() {}
class Local {}
function make() {
    new Local();
    new M;
    new Box<number>();
    new lib.Mailer();
    new Sender();
    return new M(opts()).send();
}"#,
        ),
        (
            "view.tsx",
            "import { Mailer } from './lib';\nfunction view() { return <div>{new Mailer()}</div> }",
        ),
        (
            "page.vue",
            "<script lang=\"ts\">\nimport { Mailer } from './lib';\nfunction view() { return new Mailer() }\n</script>",
        ),
    ] {
        fs::write(root.join(path), source)?;
    }
    index(
        &root,
        &root.join(".code-review-graph/graph.db"),
        true,
        Level::Full,
        false,
    )?;
    assert_eq!(
        edges(&root, "CALLS")?,
        [
            "app.ts@4 -> lib.ts::Main",
            "app.ts::make@8 -> app.ts::Local",
            "app.ts::make@9 -> lib.ts::Mailer",
            "app.ts::make@10 -> lib.ts::Box",
            "app.ts::make@11 -> lib.ts::Mailer",
            "app.ts::make@12 -> lib.ts::Mailer",
            "app.ts::make@13 -> app.ts::opts",
            "app.ts::make@13 -> lib.ts::Mailer",
            "app.ts::make@13 -> lib.ts::Mailer.send",
            "common.js@1 -> require",
            "common.js::make@2 -> legacy.cjs::Legacy",
            "page.vue::view@3 -> lib.ts::Mailer",
            "view.tsx::view@2 -> lib.ts::Mailer",
        ]
    );
    Ok(())
}

#[test]
fn builtins_shadowed_bindings_and_dynamic_receivers_do_not_invent_callers() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    for (path, source) in [
        (
            "lib.ts",
            "export class Mailer {}\nexport class Map {}\nclass Missing {}",
        ),
        (
            "imports.ts",
            "import { Map } from './lib';\nfunction custom() { new Map() }",
        ),
        ("local.js", "function custom() { new Map() }\nclass Map {}"),
        (
            "use.ts",
            r#"import * as lib from './lib';
import * as pkg from 'third-party';
import { Mailer as M } from './lib';
function pick() {}
function dynamic(x: any) {
    new Map(); new URL('x'); new Error(); new Date();
    new x.Mailer(); new this.Mailer(); new x.y.Mailer();
    new pkg.Mailer(); new lib.Missing(); new lib['Mailer']();
    new (class {})(); new (pick())();
    if (false) new lib.Mailer();
}
function shadow(lib: any, M: any) { new lib.Mailer(); new M(); }
function local() {
    { const M = other; new M(); }
    new M();
}"#,
        ),
    ] {
        fs::write(root.join(path), source)?;
    }
    index(
        &root,
        &root.join(".code-review-graph/graph.db"),
        true,
        Level::Full,
        false,
    )?;
    assert_eq!(
        edges(&root, "CALLS")?,
        [
            "imports.ts::custom@2 -> lib.ts::Map",
            "local.js::custom@1 -> local.js::Map",
            "use.ts::dynamic@9 -> use.ts::pick",
            "use.ts::local@15 -> lib.ts::Mailer",
        ]
    );
    Ok(())
}

#[test]
fn constructor_usage_tracks_test_coverage_and_incremental_updates() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = root.join(".code-review-graph/graph.db");
    let lib = root.join("lib.ts");
    let classes = "export class Mailer {}\nexport class Unused {}";
    fs::write(&lib, classes)?;
    fs::write(
        root.join("lib.test.ts"),
        "import { Mailer } from './lib';\ntest('makes', () => { new Mailer() });",
    )?;
    let app = root.join("app.ts");
    fs::write(
        &app,
        "import * as lib from './lib';\nfunction make() { new lib.Mailer() }",
    )?;
    index(&root, &db, true, Level::Full, false)?;
    let calls = edges(&root, "CALLS")?;
    let tested = edges(&root, "TESTED_BY")?;
    assert_eq!(
        calls,
        [
            "app.ts::make@2 -> lib.ts::Mailer",
            "lib.test.ts::test:makes@L2@2 -> lib.ts::Mailer",
        ]
    );
    assert_eq!(tested, ["lib.ts::Mailer@2 -> lib.test.ts::test:makes@L2"]);
    let dead = Command::new(env!("CARGO_BIN_EXE_code-review-graph"))
        .env_clear()
        .env("HOME", &root)
        .args(["dead-code", "--kind", "Class", "--json", "--repo"])
        .arg(&root)
        .output()?;
    assert!(dead.status.success(), "{dead:?}");
    let classes_dead: Vec<serde_json::Value> = serde_json::from_slice(&dead.stdout)?;
    assert_eq!(classes_dead.len(), 1);
    assert_eq!(classes_dead[0]["name"], "Unused");

    fs::remove_file(&lib)?;
    let update = || index(&root, &db, false, Level::Full, false);
    assert!(!update()?.full);
    assert!(edges(&root, "CALLS")?.is_empty());
    assert!(edges(&root, "TESTED_BY")?.is_empty());
    fs::write(&lib, classes)?;
    assert_eq!(update()?.dependent_files, ["app.ts", "lib.test.ts"]);
    assert_eq!(edges(&root, "CALLS")?, calls);
    assert_eq!(edges(&root, "TESTED_BY")?, tested);
    fs::write(
        &app,
        "import * as lib from './lib';\nfunction make() { new lib.Unused() }",
    )?;
    assert!(!update()?.full);
    assert_eq!(
        edges(&root, "CALLS")?[0],
        "app.ts::make@2 -> lib.ts::Unused"
    );
    assert_eq!(edges(&root, "TESTED_BY")?, tested);
    Ok(())
}

#[test]
fn restoring_a_barrel_target_refreshes_only_its_constructor_callers() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = root.join(".code-review-graph/graph.db");
    let lib = root.join("lib.ts");
    let source = "export class Mailer {}\nexport function ordinary() {}";
    fs::write(&lib, source)?;
    for (file, content) in [
        (
            "barrel.ts",
            "export { Mailer as Sender, ordinary } from './lib'",
        ),
        ("all.ts", "export * from './barrel'"),
        (
            "app.ts",
            "import { Sender } from './barrel';\nfunction make() { new Sender() }",
        ),
        (
            "app.test.ts",
            "import { Sender } from './barrel';\ntest('send', () => new Sender());",
        ),
        (
            "namespace.ts",
            "import * as mail from './all';\nfunction make() { new mail.Sender() }",
        ),
        ("other.ts", "export class Other {}"),
        (
            "unrelated.ts",
            "import { Other } from './other';\nimport { ordinary } from './barrel';\nfunction f() { new Other(); ordinary() }",
        ),
    ] {
        fs::write(root.join(file), content)?;
    }
    let build = |full| index(&root, &db, full, Level::Full, false);
    let callers = || -> Result<Vec<String>> {
        Ok(edges(&root, "CALLS")?
            .into_iter()
            .filter(|e| e.ends_with("-> lib.ts::Mailer"))
            .collect())
    };
    build(true)?;
    let original = callers()?;
    assert_eq!(original.len(), 3);
    let tested = edges(&root, "TESTED_BY")?;
    assert_eq!(tested, ["lib.ts::Mailer@2 -> app.test.ts::test:send@L2"]);
    fs::remove_file(&lib)?;
    assert!(!build(false)?.full);
    assert!(callers()?.is_empty());
    fs::write(&lib, source)?;
    assert_eq!(
        build(false)?.dependent_files,
        ["app.test.ts", "app.ts", "namespace.ts"]
    );
    assert_eq!(callers()?, original);
    assert_eq!(edges(&root, "TESTED_BY")?, tested);
    let middle = root.join("barrel.ts");
    let exports = fs::read(&middle)?;
    fs::remove_file(&middle)?;
    build(false)?;
    assert!(callers()?.is_empty());
    fs::write(&middle, exports)?;
    build(false)?;
    assert_eq!(callers()?, original);
    assert_eq!(edges(&root, "TESTED_BY")?, tested);
    Ok(())
}

#[test]
fn an_import_only_yields_to_declarations_visible_at_the_call_site() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let db = root.join(".code-review-graph/graph.db");
    fs::write(root.join("lib.ts"), "export class Mailer {}")?;
    fs::write(
        root.join("use.ts"),
        r#"import { Mailer as M } from "./lib";
        function make() { return new M(); }
        function local() { class M {} return new M(); }
        function loop(list) { for (const M of list) new M(); }
        function after() { return new M(); }"#,
    )?;
    index(&root, &db, true, Level::Full, false)?;
    assert_eq!(
        edges(&root, "CALLS")?,
        [
            "use.ts::after@5 -> lib.ts::Mailer",
            "use.ts::local@3 -> use.ts::M",
            "use.ts::make@2 -> lib.ts::Mailer",
        ]
    );
    Ok(())
}
