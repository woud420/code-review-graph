use anyhow::Result;
use rusqlite::Transaction;
use std::collections::HashSet;

/// Capture old flow members before replacement gives changed symbols new node IDs.
pub(in crate::canonical) fn capture<'a>(
    tx: &Transaction<'_>,
    deleted: impl Iterator<Item = &'a String>,
) -> Result<()> {
    tx.execute_batch(
        "CREATE TEMP TABLE old_flow_nodes(id INTEGER PRIMARY KEY, qn TEXT, file TEXT);
         INSERT INTO old_flow_nodes
           SELECT id, qualified_name, file_path FROM nodes WHERE file_path IN (SELECT file FROM affected)
             AND (id IN (SELECT node_id FROM flow_memberships) OR id IN (SELECT entry_point_id FROM flows));
         CREATE TEMP TABLE touched_flows(id INTEGER PRIMARY KEY);
         INSERT INTO touched_flows SELECT flow_id FROM flow_memberships WHERE node_id IN (SELECT id FROM old_flow_nodes)
           UNION SELECT id FROM flows WHERE entry_point_id IN (SELECT id FROM old_flow_nodes);",
    )?;
    if crate::canonical::metadata(tx, "build_state")?.as_deref() != Some("postprocess-pending") {
        // Any former member can become an entry point if its only caller disappears.
        tx.execute_batch(
            "CREATE TEMP TABLE flow_candidates(qn TEXT PRIMARY KEY);
             INSERT INTO flow_candidates
               SELECT n.qualified_name FROM touched_flows t JOIN flows f ON f.id=t.id JOIN nodes n ON n.id=f.entry_point_id
               UNION SELECT n.qualified_name FROM touched_flows t JOIN flow_memberships m ON m.flow_id=t.id JOIN nodes n ON n.id=m.node_id;",
        )?;
    }
    let deleted: Vec<_> = deleted.collect();
    if !deleted.is_empty() {
        tx.execute(
            "CREATE TEMP TABLE deleted_flows AS SELECT DISTINCT m.flow_id AS id FROM flow_memberships m
               JOIN old_flow_nodes n ON n.id=m.node_id WHERE n.file IN (SELECT value FROM json_each(?))",
            [serde_json::to_string(&deleted)?],
        )?;
        tx.execute_batch(
            "DELETE FROM flow_memberships WHERE flow_id IN (SELECT id FROM deleted_flows);
             DELETE FROM flows WHERE id IN (SELECT id FROM deleted_flows);",
        )?;
    }
    Ok(())
}

/// Raw and minimal updates keep stored flows and their paths attached to surviving symbols.
pub(in crate::canonical) fn remap(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TEMP TABLE flow_remap(old_id INTEGER PRIMARY KEY, new_id INTEGER);
         INSERT INTO flow_remap SELECT o.id, n.id FROM old_flow_nodes o
           JOIN nodes n ON n.qualified_name=o.qn WHERE n.id!=o.id;
         UPDATE flows SET entry_point_id=(SELECT new_id FROM flow_remap WHERE old_id=entry_point_id)
           WHERE entry_point_id IN (SELECT old_id FROM flow_remap);
         UPDATE flow_memberships SET node_id=(SELECT new_id FROM flow_remap WHERE old_id=node_id)
           WHERE node_id IN (SELECT old_id FROM flow_remap);
         UPDATE flows SET path_json=(SELECT json_group_array(coalesce(r.new_id,j.value) ORDER BY j.key)
               FROM json_each(flows.path_json) j LEFT JOIN flow_remap r ON r.old_id=j.value)
           WHERE id IN (SELECT id FROM touched_flows) AND EXISTS(SELECT 1 FROM flow_remap);
         DELETE FROM flow_memberships WHERE node_id NOT IN (SELECT id FROM nodes);
         DELETE FROM flows WHERE entry_point_id NOT IN (SELECT id FROM nodes)
           OR id NOT IN (SELECT flow_id FROM flow_memberships);
         DELETE FROM flow_memberships WHERE flow_id NOT IN (SELECT id FROM flows);",
    )?;
    Ok(())
}

pub(super) fn retrace(tx: &Transaction<'_>) -> Result<Option<HashSet<String>>> {
    let scoped = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM temp.sqlite_schema WHERE name='flow_candidates')",
        [],
        |r| r.get::<_, bool>(0),
    )?;
    if !scoped || crate::canonical::metadata(tx, "csharp_flows_dirty")?.as_deref() == Some("1") {
        return Ok(None);
    }
    // A new production caller can disqualify a root in an unchanged file.
    // Start from affected paths so SQLite need not scan every CALLS edge.
    tx.execute_batch(
        "INSERT OR IGNORE INTO flow_candidates
           SELECT target.qualified_name FROM affected a
           CROSS JOIN edges e INDEXED BY idx_edges_file ON e.file_path=a.file AND e.kind='CALLS'
           JOIN nodes caller ON caller.qualified_name=e.source_qualified
           JOIN nodes target ON target.qualified_name=e.target_qualified
           JOIN flows f ON f.entry_point_id=target.id
           WHERE target.language IN ('javascript','typescript','tsx')
             AND caller.kind NOT IN ('File','Test') AND NOT caller.is_test;
         INSERT OR IGNORE INTO touched_flows SELECT f.id FROM flows f JOIN nodes n ON n.id=f.entry_point_id
             WHERE n.qualified_name IN (SELECT qn FROM flow_candidates);
         DELETE FROM flow_memberships WHERE flow_id IN (SELECT id FROM touched_flows);
         DELETE FROM flows WHERE id IN (SELECT id FROM touched_flows);
         INSERT OR IGNORE INTO flow_candidates SELECT qualified_name FROM nodes WHERE file_path IN (SELECT file FROM affected);",
    )?;
    let mut select = tx.prepare("SELECT qn FROM flow_candidates")?;
    Ok(Some(
        select
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?,
    ))
}
