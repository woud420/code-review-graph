pub(super) mod affected;
use super::*;

const BY_KIND: &str = "FROM flows f WHERE (?1='' OR EXISTS(
    SELECT 1 FROM nodes n WHERE n.id=f.entry_point_id AND n.kind=?1))";

pub(in crate::cli) fn flow_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let raw: String = r.get("path_json")?;
    Ok(json!({
        "id": r.get::<_, i64>("id")?,
        "name": clean(&r.get::<_, String>("name")?),
        "entry_point_id": r.get::<_, Option<i64>>("entry_point_id")?,
        "depth": r.get::<_, i64>("depth")?,
        "node_count": r.get::<_, i64>("node_count")?,
        "file_count": r.get::<_, i64>("file_count")?,
        "criticality": r.get::<_, f64>("criticality")?,
        "path": serde_json::from_str::<Value>(&raw).unwrap_or_default(),
        "created_at": r.get::<_, Option<String>>("created_at")?,
        "updated_at": r.get::<_, Option<String>>("updated_at")?,
    }))
}

fn page(
    conn: &Connection,
    source: &str,
    filter: &str,
    sort: &str,
    limit: usize,
    decode: fn(&rusqlite::Row<'_>) -> rusqlite::Result<Value>,
) -> Result<(Vec<Value>, usize)> {
    // Rank IDs first so the window never buffers every path_json in the graph.
    let mut stmt = conn.prepare(&format!(
        "WITH page AS (
             SELECT f.id, count(*) OVER () AS total {source}
             ORDER BY {sort}, f.id LIMIT ?2
         )
         SELECT f.*, page.total FROM page JOIN flows f ON f.id=page.id
         ORDER BY {sort}, f.id"
    ))?;
    let mut rows = stmt.query(params![filter, limit as i64])?;
    let mut items = Vec::new();
    let mut total = 0;
    while let Some(row) = rows.next()? {
        total = row.get::<_, i64>("total")? as usize;
        items.push(decode(row)?);
    }
    Ok((items, total))
}

fn minimal_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "name": clean(&row.get::<_,String>("name")?),
        "criticality": row.get::<_,f64>("criticality")?,
        "node_count": row.get::<_,i64>("node_count")?,
    }))
}

fn order(args: &Value) -> &'static str {
    match text(args, "sort_by") {
        "name" => "f.name ASC",
        "depth" => "f.depth DESC",
        "file_count" => "f.file_count DESC",
        "node_count" => "f.node_count DESC",
        _ => "f.criticality DESC",
    }
}

pub(super) fn list(conn: &Connection, args: &Value, hints: &Hints) -> Result<Value> {
    let limit = positive(args, "limit", 50, 200)?;
    let decode = if args["detail_level"] == "minimal" {
        minimal_row
    } else {
        flow_row
    };
    let (flows, total) = page(
        conn,
        BY_KIND,
        text(args, "kind"),
        order(args),
        limit,
        decode,
    )?;
    let mut value = json!({
        "status":"ok",
        "summary":format!("Found {total} execution flow(s){}",shown(flows.len(),total)),
        "flows":flows,"total":total,"truncated":flows.len()<total
    });
    hints.add(&mut value, "list_flows_tool");
    Ok(value)
}

fn find(conn: &Connection, args: &Value) -> Result<Option<Value>> {
    let kind = text(args, "kind");
    if let Some(id) = args["flow_id"].as_i64() {
        return Ok(conn
            .query_row(
                &format!("SELECT f.* {BY_KIND} AND f.id=?2"),
                params![kind, id],
                flow_row,
            )
            .optional()?);
    }
    let Some(name) = args["flow_name"].as_str() else {
        return Ok(None);
    };
    // SQLite lower() only folds ASCII. Match the cleaned display name in Rust.
    let name = name.to_lowercase();
    let mut stmt = conn.prepare(&format!(
        "SELECT f.* {BY_KIND} ORDER BY {}, f.id LIMIT 500",
        order(args)
    ))?;
    let mut rows = stmt.query([kind])?;
    while let Some(row) = rows.next()? {
        if clean(row.get_ref("name")?.as_str()?)
            .to_lowercase()
            .contains(&name)
        {
            return Ok(Some(flow_row(row)?));
        }
    }
    Ok(None)
}

fn flow_steps(conn: &Connection, flow: &Value, limit: usize) -> Result<(Vec<Value>, usize)> {
    let Some(path) = flow["path"].as_array() else {
        return Ok((Vec::new(), 0));
    };
    let mut stmt = conn.prepare_cached(
        "SELECT n.id, n.name, n.kind, n.file_path, n.line_start, n.line_end, n.qualified_name
         FROM json_each(?1) step JOIN nodes n ON n.id=step.value
         WHERE step.type='integer' ORDER BY step.key",
    )?;
    let mut rows = stmt.query([serde_json::to_string(path)?])?;
    let mut steps = Vec::new();
    let mut total = 0;
    while let Some(row) = rows.next()? {
        total += 1;
        if steps.len() == limit {
            continue;
        }
        steps.push(json!({
            "node_id": row.get::<_,i64>(0)?,
            "name": clean(&row.get::<_,String>(1)?),
            "kind": row.get::<_,String>(2)?,
            "file": row.get::<_,String>(3)?,
            "line_start": row.get::<_,Option<i64>>(4)?,
            "line_end": row.get::<_,Option<i64>>(5)?,
            "qualified_name": clean(&row.get::<_,String>(6)?),
        }));
    }
    Ok((steps, total))
}

fn attach_steps(flow: &mut Value, steps: Vec<Value>) {
    let fields = flow.as_object_mut().expect("flow");
    let created = fields.shift_remove("created_at").unwrap_or_default();
    let updated = fields.shift_remove("updated_at").unwrap_or_default();
    fields.insert("steps".into(), Value::Array(steps));
    fields.insert("created_at".into(), created);
    fields.insert("updated_at".into(), updated);
}

pub(super) fn get(conn: &Connection, root: &Path, args: &Value, hints: &Hints) -> Result<Value> {
    let steps_max = positive(args, "max_steps", 50, 200)?;
    let mut budget = positive(args, "max_source_lines", 400, 2000)?;
    let Some(mut flow) = find(conn, args)? else {
        return Ok(
            json!({"status":"not_found","summary":"No flow found matching the given criteria."}),
        );
    };
    let (mut steps, total) = flow_steps(conn, &flow, steps_max)?;
    let mut no_source = false;
    if args["include_source"] == true {
        for step in &mut steps {
            if budget == 0 {
                no_source = true;
                break;
            }
            let path = root.join(text(step, "file"));
            if let Ok(real) = path.canonicalize()
                && real.starts_with(root)
                && real.is_file()
            {
                if let Ok(data) = fs::read(real) {
                    let content = String::from_utf8_lossy(&data);
                    let start = step["line_start"].as_u64().unwrap_or(1).saturating_sub(1) as usize;
                    let end = step["line_end"].as_u64().unwrap_or(u64::MAX) as usize;
                    let lines: Vec<_> = content
                        .lines()
                        .enumerate()
                        .take(end)
                        .skip(start)
                        .take(budget)
                        .map(|(idx, s)| format!("{}: {s}", idx + 1))
                        .collect();
                    budget -= lines.len();
                    step["source"] = json!(lines.join("\n"));
                } else {
                    step["source"] = json!("(could not read file)");
                }
            }
        }
    }
    let count = steps.len();
    attach_steps(&mut flow, steps);
    flow["total_steps"] = json!(total);
    flow["truncated"] = json!(total > count || no_source);
    if no_source {
        flow["source_truncated"] = json!(true);
    }
    let summary = format!(
        "Flow '{}': {} nodes, depth {}, criticality {:.4}{}",
        text(&flow, "name"),
        flow["node_count"],
        flow["depth"],
        flow["criticality"].as_f64().unwrap_or_default(),
        shown(count, total)
    );
    let mut value = json!({"status":"ok","summary":summary,"flow":flow});
    hints.add(&mut value, "get_flow_tool");
    Ok(value)
}

#[test]
fn flow_steps_preserve_path_order_and_repeated_nodes() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE nodes(id INTEGER PRIMARY KEY, name, kind, file_path, line_start, line_end, qualified_name);
         INSERT INTO nodes VALUES (1, 'a', 'Function', 'a.py', 1, 3, 'a.py::a'),
                                 (2, 'b', 'Function', 'a.py', 4, NULL, 'a.py::b');",
    )?;
    let flow = json!({"path": [2, 99, 1, "2", true, 2]});
    let (steps, total) = flow_steps(&db, &flow, 3)?;
    assert_eq!(total, 3);
    assert_eq!(flow_steps(&db, &flow, 1)?, (steps[..1].to_vec(), 3));
    assert_eq!(flow_steps(&db, &flow, 0)?, (Vec::new(), 3));
    assert_eq!(
        steps.iter().map(|s| &s["name"]).collect::<Vec<_>>(),
        ["b", "a", "b"]
    );
    assert_eq!(
        steps[0],
        json!({"node_id":2,"name":"b","kind":"Function","file":"a.py",
                                "line_start":4,"line_end":null,"qualified_name":"a.py::b"})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_flow_respects_kind_and_order() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../../canonical/schema.sql"))?;
        db.execute_batch(
            "INSERT INTO nodes (kind, name, qualified_name, file_path, updated_at) VALUES
                ('Function', 'b', 'b', 'b.rs', 0), ('Test', 'a', 'a', 'a.rs', 0);
             INSERT INTO flows (name, entry_point_id, depth, node_count, file_count, criticality, path_json)
                VALUES ('B flow', 1, 1, 1, 1, 1, '[1]'), ('A flow', 2, 1, 1, 1, 0, '[2]');",
        )?;
        assert!(find(&db, &json!({"flow_id":1, "kind":"Test"}))?.is_none());
        let by_name = json!({"flow_name":"flow", "sort_by":"name"});
        assert_eq!(find(&db, &by_name)?.unwrap()["id"], 2);
        let filtered = json!({"flow_name":"flow", "kind":"Function", "sort_by":"name"});
        assert_eq!(find(&db, &filtered)?.unwrap()["id"], 1);
        Ok(())
    }
}
