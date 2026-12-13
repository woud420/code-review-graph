use super::plan::{self, Plan};
use anyhow::Result;
use code_review_graph_rs::canonical::DATA_DIR_GITIGNORE;
use serde::Deserialize;
use std::{collections::BTreeSet, path::Path};

pub(super) const PATH: &str = ".code-review-graph/install-manifest.json";

#[derive(Deserialize)]
struct Record {
    version: u8,
    files: Vec<String>,
}

pub(super) fn parse(raw: &[u8], path: &Path) -> Vec<String> {
    if let Ok(record) = serde_json::from_slice::<Record>(raw)
        && record.version == 1
    {
        return record.files;
    }
    if std::str::from_utf8(raw).is_ok() {
        eprintln!(
            "Ignoring {}: it is not an install record this version reads.",
            path.display()
        );
    }
    Vec::new()
}

pub(super) fn render(files: &BTreeSet<String>) -> String {
    let record = serde_json::json!({"version": 1, "files": files});
    crate::cli::wire::json_text(&record, true) + "\n"
}

pub(super) fn update(plan: &mut Plan, root: &Path) -> Result<()> {
    let path = root.join(PATH);
    let before = plan::read_bytes(root, Path::new(PATH))?;
    let mut files: BTreeSet<_> = before
        .as_deref()
        .map(|raw| parse(raw, &path))
        .unwrap_or_default()
        .into_iter()
        .collect();
    let previous = files.len();
    let writes = plan
        .changes
        .iter()
        .filter(|c| c.after.is_some())
        .map(|c| &c.path);
    for file in writes.chain(&plan.managed) {
        if let Ok(relative) = file.strip_prefix(root)
            && !relative.starts_with(".git")
            && !relative.starts_with(".code-review-graph")
        {
            files.insert(relative.to_string_lossy().into_owned());
        }
    }
    if files.len() == previous {
        return Ok(());
    }
    if !root.join(".code-review-graph").exists() {
        let ignore = ".code-review-graph/.gitignore";
        plan.edit(root, ignore, ignore.into(), false, |_| {
            Ok(DATA_DIR_GITIGNORE.into())
        })?;
    }
    plan.stage(path, PATH.into(), before, Some(render(&files)), None);
    Ok(())
}
