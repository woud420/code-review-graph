use crate::cli::store;
use anyhow::Result;
use code_review_graph_rs::config::env_int;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    task::{JoinError, spawn_blocking},
    time::timeout,
};

fn budget(name: &str, seconds: i64) -> Option<Duration> {
    // A timeout abandons the await, not the worker. Never report failure
    // while a write could still be running and a client could retry it.
    match name {
        "build_or_update_graph_tool"
        | "run_postprocess_tool"
        | "embed_graph_tool"
        | "generate_wiki_tool"
        | "apply_refactor_tool" => None,
        "get_docs_section_tool" | "list_repos_tool" => None,
        _ if seconds > 0 => Some(Duration::from_secs(seconds as u64)),
        _ => None,
    }
}

fn provenance(root: &Path) -> Result<Value> {
    // The original read may itself be waiting on a locked database.
    let db = store::database(root, None);
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_millis(50))?;
    conn.execute_batch("BEGIN DEFERRED")?;
    store::provenance(&conn, root)
}

fn expired(name: &str, limit: Duration, root: Option<&Path>) -> Value {
    let hint = if name == "detect_changes_tool" {
        "Reduce scope with CRG_MAX_CHANGED_FUNCS / CRG_MAX_TRANSITIVE_FRONTIER, or increase CRG_TOOL_TIMEOUT."
    } else {
        "Narrow the request with whichever of changed_files, max_depth or max_results this tool accepts, or increase CRG_TOOL_TIMEOUT."
    };
    let message = format!("{name} timed out after {}s. {hint}", limit.as_secs());
    let mut data = json!({"status": "error", "error": message, "summary": message});
    if let Some(root) = root
        && let Ok(graph) = provenance(root)
        && graph.as_object().is_some_and(|obj| !obj.is_empty())
    {
        data["_graph"] = graph;
    }
    data
}

pub(super) async fn run(
    name: &str,
    root: Option<PathBuf>,
    work: impl FnOnce(Option<PathBuf>) -> Result<Value> + Send + 'static,
) -> Result<Result<Value>, JoinError> {
    let Some(limit) = budget(name, env_int("CRG_TOOL_TIMEOUT", 0)) else {
        return spawn_blocking(move || work(root)).await;
    };
    let target = root.clone();
    let worker = spawn_blocking(move || work(target));
    match timeout(limit, worker).await {
        Ok(result) => result,
        Err(_) => {
            let name = name.to_owned();
            spawn_blocking(move || Ok(expired(&name, limit, root.as_deref()))).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_positive_timeouts_bound_reads() {
        for seconds in [-1, 0, 1, 60] {
            for tool in [
                "apply_refactor_tool",
                "build_or_update_graph_tool",
                "embed_graph_tool",
                "generate_wiki_tool",
                "run_postprocess_tool",
                "get_docs_section_tool",
                "list_repos_tool",
            ] {
                assert_eq!(budget(tool, seconds), None, "{tool}");
            }
            for tool in [
                "refactor_tool",
                "detect_changes_tool",
                "cross_repo_search_tool",
                "query_graph_tool",
            ] {
                assert_eq!(
                    budget(tool, seconds),
                    (seconds > 0).then(|| Duration::from_secs(seconds as u64)),
                    "{tool}",
                );
            }
        }
    }
}
