use super::*;
use std::path::PathBuf;

const MATCHING: &str = "
    FROM flows f WHERE f.id IN (
        SELECT m.flow_id FROM flow_memberships m JOIN nodes n ON n.id=m.node_id
        WHERE n.file_path IN (SELECT value FROM json_each(?1))
    )";

pub(super) enum Projection {
    Full,
    Summaries(usize),
    Count,
}

pub(super) fn load(
    conn: &Connection,
    absolute: &[PathBuf],
    projection: Projection,
) -> Result<(Vec<Value>, usize)> {
    let filter = serde_json::to_string(absolute)?;
    let order = "ORDER BY f.criticality DESC, f.id";
    match projection {
        Projection::Count | Projection::Summaries(0) => {
            let total = conn.query_row(&format!("SELECT count(*) {MATCHING}"), [filter], |r| {
                r.get::<_, i64>(0)
            })?;
            Ok((Vec::new(), total as usize))
        }
        Projection::Summaries(limit) => {
            let mut stmt = conn.prepare(&format!(
                "SELECT id, name, criticality, depth, node_count, file_count, count(*) OVER () AS total
                 {MATCHING} {order} LIMIT ?2"
            ))?;
            let mut rows = stmt.query(params![filter, limit as i64])?;
            let mut items = Vec::new();
            let mut total = 0;
            while let Some(row) = rows.next()? {
                total = row.get::<_, i64>("total")? as usize;
                items.push(json!({
                    "id": row.get::<_, i64>("id")?,
                    "name": clean(&row.get::<_, String>("name")?),
                    "criticality": row.get::<_, f64>("criticality")?,
                    "depth": row.get::<_, i64>("depth")?,
                    "node_count": row.get::<_, i64>("node_count")?,
                    "file_count": row.get::<_, i64>("file_count")?,
                }));
            }
            Ok((items, total))
        }
        Projection::Full => {
            let mut stmt = conn.prepare(&format!("SELECT f.* {MATCHING} {order}"))?;
            let items = stmt
                .query_map([filter], flow_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let total = items.len();
            Ok((items, total))
        }
    }
}

pub(super) fn attach_steps(flow: &mut Value, steps: Vec<Value>) {
    let fields = flow.as_object_mut().expect("flow");
    let created = fields.shift_remove("created_at").unwrap_or_default();
    let updated = fields.shift_remove("updated_at").unwrap_or_default();
    fields.insert("steps".into(), Value::Array(steps));
    fields.insert("created_at".into(), created);
    fields.insert("updated_at".into(), updated);
}

pub(super) fn run(conn: &Connection, root: &Path, args: &Value, hints: &Hints) -> Result<Value> {
    let files = match super::super::changes::paths(root, args) {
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
        Projection::Full
    };
    let (mut items, total) = load(conn, &absolute, projection)?;
    items.truncate(limit);
    let mut truncated = items.len() < total;
    if !minimal {
        let mut budget = 400;
        for flow in &mut items {
            let mut steps = flow_steps(conn, flow)?;
            let count = steps.len();
            steps.truncate(budget);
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
