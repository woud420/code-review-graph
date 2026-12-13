use super::*;

#[test]
fn value_and_type_references_keep_repetitions_and_skip_short_or_uppercase_names() {
    let file = parse_typescript(
        Path::new("use.ts"),
        "import { handler, Input, X, API, self, 回调 } from './api';\n\
         function run(value: Input, x: X) {\n\
             consume(handler, handler, X, API, self, 回调);\n\
         }",
    )
    .unwrap();
    let mut references = file.typescript.references;
    references.sort();
    assert_eq!(
        references,
        [
            ("run".into(), "Input".into(), 2),
            ("run".into(), "handler".into(), 3),
            ("run".into(), "handler".into(), 3),
            ("run".into(), "回调".into(), 3),
        ],
    );
}

#[test]
fn preserves_module_bindings_for_named_default_namespace_and_reexports() {
    let file = parse_typescript(
        Path::new("barrel.ts"),
        r#"
        import direct, { real as renamed } from "./original.js";
        import * as group from "./group.js";
        import "./effect.js";
        export { renamed as publicName };
        export { default as run } from "./other.js";
        export * from "./more.js";
        export default function local() { direct(); group.entry(); renamed(); }
        export const task = () => local();
    "#,
    )
    .unwrap();
    let imports: Vec<_> = file
        .imports
        .iter()
        .map(|i| (i.local.as_str(), i.imported.as_str(), i.module.as_str()))
        .collect();
    for import in [
        ("direct", "default", "./original.js"),
        ("renamed", "real", "./original.js"),
        ("group", "*", "./group.js"),
        ("", "", "./effect.js"),
    ] {
        assert!(
            imports.contains(&import),
            "missing {import:?} in {imports:?}"
        );
    }
    let exports: Vec<_> = file
        .exports
        .iter()
        .map(|e| (e.name.as_str(), e.local.as_str(), e.module.as_deref()))
        .collect();
    for export in [
        ("publicName", "renamed", None),
        ("run", "default", Some("./other.js")),
        ("*", "*", Some("./more.js")),
        ("default", "local", None),
        ("task", "task", None),
    ] {
        assert!(
            exports.contains(&export),
            "missing {export:?} in {exports:?}"
        );
    }
    assert!(
        file.calls
            .iter()
            .any(|c| c.caller == "local" && c.callee == "group.entry")
    );
}

#[test]
fn inline_callbacks_keep_the_enclosing_caller() {
    let file = parse_typescript(
        Path::new("source.ts"),
        "function outer() {\n \
        [1].map(x => use(x));\n [1].map((x) => use(x));\n \
        [1].map((x,y) => use(x));\n [1].map(() => use(0));\n }\n \
        const assigned = x => use(x);\n use(1);",
    )
    .unwrap();
    let callers: Vec<_> = file
        .calls
        .iter()
        .filter(|c| c.callee == "use")
        .map(|c| (c.caller.as_str(), c.line))
        .collect();
    assert_eq!(
        callers,
        [
            ("outer", 2),
            ("outer", 3),
            ("outer", 4),
            ("outer", 5),
            ("assigned", 7),
            ("<module>", 8)
        ]
    );
}

#[test]
fn jsx_methods_and_test_bodies_keep_their_caller() {
    let file = parse_typescript(Path::new("view.test.tsx"), "class View {\n render() { this.refresh(); return <Box title='hi'/>; }\n refresh() {}\n}\n it('mounts view', () => create());").unwrap();
    let calls: Vec<_> = file
        .calls
        .iter()
        .map(|c| (c.caller.as_str(), c.callee.as_str()))
        .collect();
    assert!(calls.contains(&("View.render", "View.refresh")));
    assert!(calls.contains(&("View.render", "Box")));
    assert!(calls.contains(&("it:mounts view@L5", "create")));
    assert!(
        file.symbols
            .iter()
            .any(|s| s.name == "View" && s.start_line == 1 && s.end_line == 4)
    );
}

#[test]
fn static_import_counts_exclude_re_exports() {
    let file = parse_typescript(
        Path::new("sample.ts"),
        "import 'item'; export * from 'item'; import 'item'; export * from 'other';",
    )
    .unwrap();
    let modules: Vec<_> = file
        .typescript
        .imports
        .iter()
        .map(|site| (site.line, site.module.as_str()))
        .collect();
    assert_eq!(modules, [(1, "item"), (1, "item")]);
}

#[test]
fn static_commonjs_bindings_and_live_branches() {
    let file = parse_typescript(
        Path::new("main.cjs"),
        "const {go: run} = require('./service');\n if (false) skip(); else run();",
    )
    .unwrap();
    assert!(
        file.imports
            .iter()
            .any(|i| i.local == "run" && i.imported == "go" && i.module == "./service")
    );
    assert!(file.calls.iter().all(|c| c.callee != "skip"));
    assert!(file.calls.iter().any(|c| c.callee == "run"));
}

#[test]
fn block_scoped_requires_and_import_promises_do_not_bind_module_namespaces() {
    let source = "function setup() { const local = require('./a'); }
        const pending = import('./b');
        import(dynamicPath);
        if (false) require('./unused');";
    let file = parse_typescript(Path::new("main.js"), source).unwrap();
    assert_eq!(file.imports.len(), 3);
    assert!(file.imports.iter().all(|i| i.local.is_empty()));
    assert_eq!(file.calls.len(), 1);
    assert_eq!(file.calls[0].caller, "setup");
    assert_eq!(file.calls[0].callee, "require");
}

#[test]
fn callbacks_preserve_named_arrows_and_lexical_parameter_types() {
    let file = parse_typescript(
        Path::new("widget.ts"),
        r#"
        class Widget { save = item => fetchItem(item); }
        router.handle = x => fetchItem(x);
        function draw(svc: Outer) {
            items.map((svc: Inner) => svc.run());
            items.map(svc => svc.run());
            svc.run();
        }
    "#,
    )
    .unwrap();
    let functions: Vec<_> = file
        .symbols
        .iter()
        .filter(|s| s.kind == "Function")
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(functions, ["Widget.save", "router.handle", "draw"]);
    let targets: Vec<_> = file
        .typescript
        .members
        .iter()
        .filter(|(_, name, _, _)| name == "svc.run")
        .map(|(caller, _, _, extra)| (caller.as_str(), extra["receiver_type"].as_str()))
        .collect();
    assert_eq!(
        targets,
        [
            ("draw", Some("Inner")),
            ("draw", None),
            ("draw", Some("Outer"))
        ]
    );
}
