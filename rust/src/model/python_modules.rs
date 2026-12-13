use std::{collections::HashSet, path::Path, sync::LazyLock};

static STDLIB: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    include_str!("../canonical/imports/stdlib-modules.txt")
        .split_whitespace()
        .collect()
});

pub(crate) fn absolute_module(
    from: &str,
    module: &str,
    exists: impl Fn(&str) -> bool,
) -> Option<String> {
    if module.is_empty()
        || module
            .split('.')
            .any(|v| v.is_empty() || !v.chars().all(|c| c == '_' || c.is_alphanumeric()))
    {
        return None;
    }
    let tail = module.replace('.', "/");
    let standard = STDLIB.contains(module.split('.').next()?);
    for directory in Path::new(from).parent()?.ancestors() {
        if standard && exists(directory.join("__init__.py").to_str()?) {
            continue;
        }
        let base = directory.join(&tail);
        for file in [base.join("__init__.py"), base.with_extension("py")] {
            let candidate = file.to_str()?;
            if exists(candidate) {
                return Some(candidate.into());
            }
        }
    }
    None
}

#[test]
fn dotted_stdlib_import_skips_package_local_shadow() {
    let exists = |path: &str| {
        matches!(
            path,
            "pkg/__init__.py" | "pkg/json/tool.py" | "json/tool.py" | "pkg/json_extra/tool.py"
        )
    };
    assert_eq!(
        absolute_module("pkg/main.py", "json.tool", exists).as_deref(),
        Some("json/tool.py")
    );
    assert_eq!(
        absolute_module("pkg/main.py", "json_extra.tool", exists).as_deref(),
        Some("pkg/json_extra/tool.py")
    );
}
