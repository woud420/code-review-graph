use super::store;
use anyhow::{Result, ensure};
use rusqlite::{Connection, params_from_iter, types::Value as Sql};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

mod full_text;
mod ranking;
use ranking::{Boost, Candidate};
pub(in crate::cli) use ranking::{TEST_INTENT, identifiers, test_file};
mod snippets;

pub(in crate::cli) use full_text::fts;

#[derive(Deserialize)]
#[serde(default)]
pub struct Options {
    pub query: String,
    pub kind: Option<String>,
    pub limit: i64,
    pub detail_level: String,
    pub include_source: bool,
    pub expand_neighbors: bool,
    pub max_source_lines: i64,
    pub provider: Option<String>,
    pub model: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            query: String::new(),
            kind: None,
            limit: 20,
            detail_level: "standard".into(),
            include_source: false,
            expand_neighbors: false,
            max_source_lines: 60,
            provider: None,
            model: None,
        }
    }
}

type Ranked = Vec<(i64, f64)>;

fn keyword(conn: &Connection, query: &str, kind: Option<&str>, limit: i64) -> Result<Ranked> {
    let lower = query.to_lowercase();
    let tokens = lower.split_whitespace().collect::<Vec<_>>();
    if tokens.is_empty() {
        return Ok(vec![]);
    }
    let mut bindings = Vec::new();
    let mut filters = Vec::new();
    for token in tokens {
        filters.push("(lower(name) LIKE ? OR lower(qualified_name) LIKE ?)");
        let pattern = Sql::Text(format!("%{token}%"));
        bindings.extend([pattern.clone(), pattern]);
    }
    if let Some(k) = kind {
        filters.push("kind=?");
        bindings.push(Sql::Text(k.into()));
    } else {
        filters.push("kind!='Output'");
    }
    bindings.push(Sql::Integer(limit));
    let sql = format!(
        "SELECT id,name FROM nodes WHERE {} LIMIT ?",
        filters.join(" AND ")
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut hits = stmt
        .query_map(params_from_iter(bindings), |r| {
            let name = r.get::<_, String>(1)?.to_lowercase();
            Ok((
                r.get(0)?,
                if name == lower {
                    3.0
                } else if name.starts_with(&lower) {
                    2.0
                } else {
                    1.0
                },
            ))
        })?
        .collect::<rusqlite::Result<Ranked>>()?;
    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(hits)
}

pub(in crate::cli) fn ranked(
    conn: &Connection,
    root: &Path,
    options: &Options,
    window: i64,
) -> Result<(&'static str, Vec<Value>)> {
    let (mode, rows) = ranked_hits(conn, root, options, window)?;
    Ok((
        mode,
        rows.into_iter().map(|(_, node)| node.render()).collect(),
    ))
}

pub(in crate::cli) fn ranked_with_ids(
    conn: &Connection,
    root: &Path,
    options: &Options,
    window: i64,
) -> Result<(&'static str, Vec<(i64, Value)>)> {
    let (mode, rows) = ranked_hits(conn, root, options, window)?;
    Ok((
        mode,
        rows.into_iter()
            .map(|(id, node)| (id, node.render()))
            .collect(),
    ))
}

fn ranked_hits(
    conn: &Connection,
    root: &Path,
    options: &Options,
    window: i64,
) -> Result<(&'static str, Vec<(i64, Candidate)>)> {
    let query = &options.query;
    if query.trim().is_empty() {
        return Ok(("none", vec![]));
    }
    let fetch = window.saturating_mul(3);
    let kind = options.kind.as_deref().filter(|s| !s.is_empty());
    let boost = Boost::new(query, kind);
    let mut hits = full_text::candidates(conn, query, kind, fetch, Some(&boost))?;
    let vectors = code_review_graph_rs::canonical::embeddings::rank(
        conn,
        query,
        options.provider.as_deref(),
        options.model.as_deref(),
        kind,
        fetch as usize,
    )
    .unwrap_or_else(|err| {
        eprintln!("WARNING: Embedding search failed: {err}");
        vec![]
    });
    let mode = if hits.is_empty() && vectors.is_empty() {
        hits = keyword(conn, query, kind, fetch)?;
        if hits.is_empty() {
            return Ok(("none", vec![]));
        }
        "keyword"
    } else if vectors.is_empty() {
        // FTS already returns unique rows in rank order, including any refill.
        for (rank, (_, score)) in hits.iter_mut().enumerate() {
            *score = 1.0 / (61 + rank) as f64;
        }
        "fts"
    } else {
        let mode = if hits.is_empty() {
            "semantic"
        } else {
            "hybrid"
        };
        let mut merged = indexmap::IndexMap::<i64, f64>::new();
        for ranked in [hits, vectors] {
            for (rank, (id, _)) in ranked.into_iter().enumerate() {
                *merged.entry(id).or_default() += 1.0 / (61 + rank) as f64;
            }
        }
        hits = merged.into_iter().collect();
        hits.sort_by(|a, b| b.1.total_cmp(&a.1));
        mode
    };
    Ok((mode, boost.rerank(conn, root, hits, window as usize)?))
}

fn clean(s: &str, limit: usize) -> String {
    s.chars()
        .filter(|c| *c >= ' ' || *c == '\t' || *c == '\n')
        .take(limit)
        .collect()
}

fn confidence(conn: &Connection, root: &Path, query: &str) -> Result<String> {
    if !conn.query_row("SELECT EXISTS(SELECT 1 FROM nodes)", [], |r| {
        r.get::<_, bool>(0)
    })? {
        return Ok("graph is empty: nothing is indexed, so this 0 says nothing about the code; run `code-review-graph build`".into());
    }
    if let Some(sha) = store::metadata(conn, "git_head_sha")? {
        let head = store::git(root, &["rev-parse", "HEAD"]);
        if !sha.is_empty() && !head.is_empty() && sha != head {
            return Ok("graph is stale: built at an older commit than HEAD, so this 0 may be out of date; run `code-review-graph update`".into());
        }
    }
    let prefix = "no indexed node matches '";
    let suffix = "'; search covers names, paths and signatures, not source text";
    let max = 140 - prefix.len() - suffix.len();
    let clean = clean(query, 140)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let fragment = if clean.chars().count() > max {
        format!("{}~", clean.chars().take(max - 1).collect::<String>())
    } else {
        clean
    };
    Ok(format!("{prefix}{fragment}{suffix}"))
}

pub fn run(conn: &Connection, root: &Path, options: &Options) -> Result<Value> {
    ensure!(
        options.limit > 0,
        "limit must be an integer greater than or equal to 1"
    );
    let minimal = options.detail_level == "minimal";
    let shown = options.limit.min(if minimal { 5 } else { 100 });
    let window = shown * 3;
    let (mode, rows) = ranked_hits(conn, root, options, window)?;
    let total = rows.len();
    let mut hits: Vec<_> = rows
        .into_iter()
        .take(shown as usize)
        .map(|(_, hit)| hit.render())
        .collect();
    let omitted = if options.include_source && !minimal {
        snippets::attach(conn, root, &mut hits, options)?
    } else {
        0
    };
    if minimal {
        for node in &mut hits {
            *node = json!({"name":node["name"],"kind":node["kind"],"file_path":node["file_path"],"score":node["score"]});
        }
    }
    let lower_bound = total >= window as usize;
    let mut summary = format!(
        "Found {total}{} node(s) matching '{}'",
        if lower_bound { "+" } else { "" },
        options.query
    );
    if let Some(kind) = options.kind.as_ref().filter(|s| !s.is_empty()) {
        summary.push_str(&format!(" (kind={kind})"));
    }
    let omitted_hits = total - hits.len();
    if omitted_hits > 0 {
        summary.push_str(&format!(", showing {} of {total}", hits.len()));
    }
    let mut answer = json!({"status":"ok","query":options.query,"search_mode":mode,"summary":summary,"results":hits,
        "result_count":total,"total":total,"truncated":omitted_hits>0,"results_omitted":omitted_hits});
    if lower_bound {
        answer["total_is_lower_bound"] = json!(true);
    }
    if omitted > 0 {
        answer["source_omitted"] = json!(omitted);
    }
    if total == 0 {
        answer["confidence"] = json!(confidence(conn, root, &options.query)?);
    }
    if !minimal {
        answer["_hints"] = json!({"next_steps":[
        {"tool":"query_graph_tool","suggestion":"Inspect callers/callees of a search result"},
        {"tool":"get_flow_tool","suggestion":"See the execution flow through a matched node"},
        {"tool":"get_impact_radius_tool","suggestion":"Check the blast radius from matched nodes"}],
        "related":[],"warnings":[]});
    }
    Ok(answer)
}
