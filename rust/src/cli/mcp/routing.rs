use super::Server;
use crate::cli::{absolute, registry};
use anyhow::{Result, bail};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub(super) const INSTRUCTIONS: &str = "\nThis server serves several repositories: pass repo_root, the absolute path of a registered repository, on every call. list_repos_tool lists them.";

fn printable(path: &str) -> String {
    path.chars()
        .filter(|&c| c == '\t' || c == '\n' || c >= ' ')
        .take(256)
        .collect()
}

fn registered(requested: Option<&str>) -> Result<PathBuf> {
    let Some(raw) = requested.filter(|p| !p.is_empty()) else {
        bail!(
            "repo_root is required. This server serves several repositories (serve --multi-repo), so every call must name one: pass the absolute path of a registered repository. list_repos_tool lists them."
        );
    };
    let path = Path::new(raw);
    if !path.is_absolute() {
        bail!(
            "repo_root must be an absolute path on this server, got: {}",
            printable(raw)
        );
    }
    if raw.contains('\0') {
        bail!("repo_root cannot be checked: embedded null byte");
    }
    let wanted = match path.canonicalize() {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => path.to_owned(),
        Err(e) => bail!("repo_root cannot be checked: {e}"),
    };
    // Reload on every request so unregister takes effect in existing sessions.
    for entry in registry::list()? {
        if let Some(known) = entry["path"].as_str()
            && Path::new(known).canonicalize().is_ok_and(|p| p == wanted)
        {
            return Ok(wanted);
        }
    }
    bail!(
        "repo_root is not a registered repository: {}. This server only serves registered repositories: run `code-review-graph register <path>` to add one, or call list_repos_tool to see them.",
        printable(&wanted.to_string_lossy())
    )
}

impl Server {
    pub(super) async fn tool_root(
        &self,
        name: &str,
        args: &Map<String, Value>,
    ) -> Result<Option<PathBuf>> {
        if matches!(name, "list_repos_tool" | "cross_repo_search_tool") {
            return Ok(None);
        }
        let requested = args.get("repo_root").and_then(Value::as_str);
        let Some(default) = &self.default_root else {
            let path = requested.map(str::to_owned);
            return tokio::task::spawn_blocking(move || registered(path.as_deref()))
                .await?
                .map(Some);
        };
        if let Some(path) = requested.map(PathBuf::from) {
            return tokio::task::spawn_blocking(move || absolute(&path))
                .await?
                .map(Some);
        }
        Ok(Some(default.clone()))
    }
}
