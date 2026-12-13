use super::*;
use std::path::PathBuf;

const MATCHING: &str = "
    FROM flows f WHERE f.id IN (
        SELECT m.flow_id FROM flow_memberships m JOIN nodes n ON n.id=m.node_id
        WHERE n.file_path IN (SELECT value FROM json_each(?1))
    )";

pub(in crate::cli::reports) enum Projection {
    Full,
    Page(usize),
    Summaries(usize),
    Count,
}

pub(in crate::cli::reports) fn load(
    conn: &Connection,
    absolute: &[PathBuf],
    projection: Projection,
) -> Result<(Vec<Value>, usize)> {
    let filter = serde_json::to_string(absolute)?;
    match projection {
        Projection::Count | Projection::Summaries(0) | Projection::Page(0) => {
            let total = conn.query_row(&format!("SELECT count(*) {MATCHING}"), [filter], |r| {
                r.get::<_, i64>(0)
            })?;
            Ok((Vec::new(), total as usize))
        }
        Projection::Summaries(limit) => page(
            conn,
            MATCHING,
            &filter,
            "f.criticality DESC",
            limit,
            summary_row,
        ),
        Projection::Page(limit) => page(
            conn,
            MATCHING,
            &filter,
            "f.criticality DESC",
            limit,
            flow_row,
        ),
        Projection::Full => {
            let mut stmt = conn.prepare(&format!(
                "SELECT f.* {MATCHING} ORDER BY f.criticality DESC, f.id"
            ))?;
            let mut items = Vec::new();
            for row in stmt.query_map([filter], flow_row)? {
                let mut flow = row?;
                let (steps, _) = flow_steps(conn, &flow, usize::MAX)?;
                attach_steps(&mut flow, steps);
                items.push(flow);
            }
            let total = items.len();
            Ok((items, total))
        }
    }
}

fn summary_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": row.get::<_, i64>("id")?,
        "name": clean(&row.get::<_, String>("name")?),
        "criticality": row.get::<_, f64>("criticality")?,
        "depth": row.get::<_, i64>("depth")?,
        "node_count": row.get::<_, i64>("node_count")?,
        "file_count": row.get::<_, i64>("file_count")?,
    }))
}

pub(in crate::cli::reports) fn run(
    conn: &Connection,
    root: &Path,
    args: &Value,
    hints: &Hints,
) -> Result<Value> {
    let files = match crate::cli::changes::paths(root, args) {
        Ok(files) => files,
        Err(e) => return Ok(json!({"status":"error","error":e.to_string()})),
    };
    if files.is_empty() {
        return Ok(
            json!({"status":"ok","summary":"No changed files detected.","affected_flows":[],"total":0,"truncated":false}),
        );
    }
    let absolute: Vec<_> = files
        .iter()
        .map(|p| root.join(p.replace('\\', "/")))
        .collect();
    let minimal = args["detail_level"] == "minimal";
    let cap = if minimal { 500 } else { 25 };
    let request = integer(args, "max_flows", 50)?;
    let limit = if request > 0 {
        (request as usize).min(cap)
    } else {
        cap
    };
    let projection = if minimal {
        Projection::Summaries(limit)
    } else {
        Projection::Page(limit)
    };
    let (mut items, total) = load(conn, &absolute, projection)?;
    let mut truncated = items.len() < total;
    if !minimal {
        let mut budget = 400;
        for flow in &mut items {
            let (steps, count) = flow_steps(conn, flow, budget)?;
            budget -= steps.len();
            let cut = count > steps.len();
            attach_steps(flow, steps);
            flow["total_steps"] = json!(count);
            if cut {
                flow["steps_omitted"] = json!(true);
                truncated = true;
            }
        }
    }
    let mut out = json!({"status":"ok","summary":format!("{total} flow(s) affected by changes in {} file(s){}",files.len(),shown(items.len(),total)),"changed_files":files,"affected_flows":items,"total":total,"truncated":truncated});
    hints.add(&mut out, "get_affected_flows_tool");
    Ok(out)
}
