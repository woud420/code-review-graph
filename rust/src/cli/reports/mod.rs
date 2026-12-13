mod analysis;
mod architecture;
pub(super) mod context;
pub(super) mod detect;
pub(super) mod eval;
mod flows;
use flows::affected;
pub(super) use flows::flow_row;
pub(super) mod history;
mod impact;
mod refactor;
pub(super) use refactor::dead_code;
mod review;
mod traverse;
mod usage;
use super::query::{clean, node, subset, text};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    path::Path,
    sync::{Mutex, OnceLock},
};

fn integer(args: &Value, key: &str, default: i64) -> Result<i64> {
    match args.get(key) {
        None => Ok(default),
        Some(v) => v
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("{key} must be an integer")),
    }
}
fn positive(args: &Value, key: &str, default: i64, cap: usize) -> Result<usize> {
    let i = integer(args, key, default)?;
    ensure!(
        i >= 1,
        "{key} must be an integer greater than or equal to 1"
    );
    Ok((i as usize).min(cap))
}
fn shown(n: usize, total: usize) -> String {
    if n < total {
        format!(", showing {n} of {total}")
    } else {
        String::new()
    }
}

pub fn large(conn: &Connection, root: &Path, args: &Value) -> Result<Value> {
    let lines = integer(args, "min_lines", 50)?;
    let minimal = args["detail_level"] == "minimal";
    let limit = positive(args, "limit", 50, if minimal { 25 } else { 100 })?;
    let kind = text(args, "kind");
    let path = text(args, "file_path_pattern");
    let filter = "FROM nodes WHERE line_start IS NOT NULL AND line_end IS NOT NULL AND line_end-line_start+1>=?1 AND extra NOT LIKE '%\"verilog_kind\"%' AND (?2='' OR kind=?2) AND (?3='' OR file_path LIKE '%'||?3||'%')";
    let total: i64 = conn.query_row(
        &format!("SELECT count(*) {filter}"),
        params![lines, kind, path],
        |r| r.get(0),
    )?;
    let total = total as usize;
    let mut stmt = conn.prepare(&format!(
        "SELECT * {filter} ORDER BY (line_end-line_start+1) DESC LIMIT ?4"
    ))?;
    let mut values = stmt
        .query_map(params![lines, kind, path, limit as i64], node)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut summary = format!("Found {total} node(s) with >= {lines} lines");
    if !kind.is_empty() {
        summary += &format!(" (kind={kind})");
    }
    if !path.is_empty() {
        summary += &format!(" matching '{path}'");
    }
    summary += &format!("{}:", shown(values.len(), total));
    for (index, n) in values.iter_mut().enumerate() {
        let f = Path::new(text(n, "file_path"));
        let rel = f
            .strip_prefix(root)
            .unwrap_or(f)
            .to_string_lossy()
            .into_owned();
        let start = n["line_start"].as_i64().unwrap_or(0);
        let end = n["line_end"].as_i64().unwrap_or(0);
        let size = if start == 0 || end == 0 {
            0
        } else {
            end - start + 1
        };
        n["line_count"] = json!(size);
        n["relative_path"] = json!(rel);
        if index < 10 {
            summary += &format!(
                "\n  {size:>4} lines | {:>8} | {} ({rel}:{start})",
                text(n, "kind"),
                text(n, "name")
            );
        }
        if minimal {
            *n = subset(
                n,
                &["name", "kind", "relative_path", "line_start", "line_count"],
            );
        }
    }
    if values.len() > 10 {
        summary += &format!("\n  ... and {} more", values.len() - 10);
    }
    Ok(
        json!({"status":"ok","summary":summary,"total_found":total,"total":total,"result_count":total,
        "results_omitted":total-values.len(),"truncated":total>values.len(),"min_lines":lines,"results":values}),
    )
}

#[derive(Default)]
pub struct Hints {
    refactors: refactor::apply::Pending,
    state: Mutex<HintState>,
}
#[derive(Default)]
struct HintState {
    used: VecDeque<String>,
    touched: std::collections::HashSet<String>,
}
impl Hints {
    fn remember_refactor(&self, conn: &Connection, root: &Path, edits: &[Value]) -> Result<String> {
        let id: String = conn.query_row("SELECT lower(hex(randomblob(4)))", [], |r| r.get(0))?;
        self.refactors.remember(conn, &id, root, edits)?;
        Ok(id)
    }

    pub fn apply_refactor(&self, root: &Path, args: &Value) -> Result<Value> {
        self.refactors.apply(root, args)
    }
    fn add(&self, result: &mut Value, name: &str) {
        static WORKFLOW: OnceLock<Value> = OnceLock::new();
        let workflow = WORKFLOW.get_or_init(|| {
            serde_json::from_str(include_str!("../../../assets/cli/workflow.json"))
                .expect("bundled workflow")
        });
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let used = &mut state.used;
        if used.len() >= 100 {
            used.pop_front();
        }
        used.push_back(name.into());
        let steps: Vec<_> = workflow[name]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|hint| !used.iter().any(|k| k == text(hint, "tool")))
            .take(3)
            .collect();
        let mut related = Vec::new();
        for f in result["impacted_files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !state.touched.contains(f) && !related.contains(&f) {
                related.push(f);
                if related.len() == 3 {
                    break;
                }
            }
        }
        let mut warnings = Vec::new();
        if let Some(gaps) = result["test_gaps"].as_array().filter(|g| !g.is_empty()) {
            let names = gaps
                .iter()
                .take(5)
                .filter_map(|g| g.as_str().or_else(|| g["name"].as_str()))
                .collect::<Vec<_>>()
                .join(", ");
            warnings.push(format!("Test coverage gaps: {names}"));
        }
        if let Some(score) = result["risk_score"].as_f64().filter(|n| *n > 0.7) {
            warnings.push(format!("High risk score ({score:.2}) — review carefully"));
        }
        for text in result["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .take(3)
            .filter_map(|w| w.as_str().or_else(|| w["message"].as_str()))
        {
            warnings.push(text.to_owned());
        }
        warnings.truncate(3);
        for k in ["changed_files", "impacted_files"] {
            state.touched.extend(
                result[k]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
        }
        result["_hints"] = json!({"next_steps":steps,"related":related,"warnings":warnings});
    }
}

pub(super) fn group_rows(conn: &Connection, sort: &str, min_size: i64) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT * FROM communities WHERE size>=?1 ORDER BY {sort}"
    ))?;
    let groups=stmt.query_map([min_size], |r| {
        Ok(json!({"id":r.get::<_,i64>("id")?,"name":clean(&r.get::<_,String>("name")?),"level":r.get::<_,i64>("level")?,
            "cohesion":r.get::<_,f64>("cohesion")?,"size":r.get::<_,i64>("size")?,"dominant_language":r.get::<_,Option<String>>("dominant_language")?.unwrap_or_default(),
            "description":clean(&r.get::<_,Option<String>>("description")?.unwrap_or_default())}))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(groups)
}

pub fn communities(conn: &Connection, args: &Value, single: bool, hints: &Hints) -> Result<Value> {
    let sort = match text(args, "sort_by") {
        "cohesion" => "cohesion DESC",
        "name" => "name ASC",
        _ => "size DESC",
    };
    let mut groups = group_rows(conn, sort, integer(args, "min_size", 0)?)?;
    let member_cap = positive(args, "max_members", if single { 25 } else { 10 }, 25)?;
    let total = groups.len();
    if single {
        let group = if let Some(id) = args["community_id"].as_i64() {
            groups.into_iter().find(|g| g["id"] == id)
        } else {
            args["community_name"].as_str().and_then(|name| {
                groups.into_iter().find(|g| {
                    text(g, "name")
                        .to_lowercase()
                        .contains(&name.to_lowercase())
                })
            })
        };
        let Some(group) = group else {
            return Ok(
                json!({"status":"not_found","summary":"No community found matching the given criteria."}),
            );
        };
        groups = vec![group];
    } else {
        groups.truncate(positive(args, "max_results", 50, 200)?);
    }
    let mut stmt = conn.prepare("SELECT * FROM nodes WHERE community_id=?1")?;
    for g in &mut groups {
        if !single && args["detail_level"] == "minimal" {
            *g = subset(g, &["name", "size", "cohesion"]);
            continue;
        }
        let mut members = stmt
            .query_map([g["id"].as_i64()], node)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let member_count = members.len();
        members.truncate(member_cap);
        g["members"] = json!(
            members
                .iter()
                .map(|n| &n["qualified_name"])
                .collect::<Vec<_>>()
        );
        if single && args["include_members"] == true {
            g["member_details"] = json!(members);
        }
        if member_count > member_cap {
            g["members_total"] = json!(member_count);
            g["members_truncated"] = json!(true);
            if g.get("member_details").is_some() {
                g["member_details_total"] = json!(member_count);
            }
        }
    }
    let mut value = if single {
        let g = &groups[0];
        json!({"status":"ok","summary":format!("Community '{}': {} nodes, cohesion {:.4}",text(g,"name"),g["size"],g["cohesion"].as_f64().unwrap_or_default()),"community":g})
    } else {
        json!({"status":"ok","summary":format!("Found {total} communities{}",shown(groups.len(),total)),"communities":groups,"total":total,"truncated":groups.len()<total})
    };
    hints.add(
        &mut value,
        if single {
            "get_community_tool"
        } else {
            "list_communities_tool"
        },
    );
    Ok(value)
}

pub const NAMES: &[&str] = &[
    "get_impact_radius_tool",
    "get_review_context_tool",
    "traverse_graph_tool",
    "refactor_tool",
    "detect_changes_tool",
    "get_minimal_context_tool",
    "get_affected_flows_tool",
    "get_knowledge_gaps_tool",
    "get_suggested_questions_tool",
    "get_hub_nodes_tool",
    "get_bridge_nodes_tool",
    "get_surprising_connections_tool",
    "get_architecture_overview_tool",
    "find_large_functions_tool",
    "list_flows_tool",
    "get_flow_tool",
    "list_communities_tool",
    "get_community_tool",
];
pub fn run(
    conn: &Connection,
    root: &Path,
    name: &str,
    args: &Value,
    hints: &Hints,
) -> Result<Value> {
    match name {
        "get_minimal_context_tool" => context::run(conn, root, args),
        "detect_changes_tool" => detect::run(conn, root, args, hints),
        "refactor_tool" => refactor::run(conn, root, args, hints),
        "traverse_graph_tool" => traverse::run(conn, root, args),
        "get_review_context_tool" => review::run(conn, root, args),
        "get_impact_radius_tool" => impact::run(conn, root, args),
        "get_affected_flows_tool" => affected::run(conn, root, args, hints),
        name if analysis::NAMES.contains(&name) => analysis::run(conn, root, name, args),
        "get_architecture_overview_tool" => architecture::run(conn, args, hints),
        "find_large_functions_tool" => large(conn, root, args),
        "list_flows_tool" => flows::list(conn, args, hints),
        "get_flow_tool" => flows::get(conn, root, args, hints),
        "list_communities_tool" | "get_community_tool" => {
            communities(conn, args, name == "get_community_tool", hints)
        }
        _ => anyhow::bail!("Unknown graph report '{name}'"),
    }
}
