use super::*;

pub(in crate::cli::reports) struct Radius {
    pub changed: Vec<Value>,
    pub impacted: Vec<Value>,
    pub files: Vec<String>,
    pub edges: Vec<Value>,
    pub total: usize,
    pub unresolved: i64,
    pub resolved: Vec<String>,
    pub unmatched: Vec<String>,
}

fn config(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|n| n.trim().parse::<f64>().ok())
        .filter(|x| *x > 0.0 && *x < 1.0)
        .unwrap_or(default)
}

pub(in crate::cli::reports) fn run(
    conn: &Connection,
    root: &Path,
    inputs: &[String],
    depth: usize,
    cap: usize,
    direct: bool,
) -> Result<Radius> {
    let mut radius = nodes_only(conn, root, inputs, depth, cap, direct)?;
    radius.edges = collect_edges(conn, &radius.changed, &radius.impacted, direct)?;
    Ok(radius)
}

pub(super) fn nodes_only(
    conn: &Connection,
    root: &Path,
    inputs: &[String],
    depth: usize,
    cap: usize,
    direct: bool,
) -> Result<Radius> {
    let (resolved, unmatched) = resolve_paths(conn, root, inputs)?;
    seed(conn, &resolved)?;
    expand(conn, depth, direct)?;
    let changed = conn
        .prepare("SELECT * FROM nodes WHERE qualified_name IN(SELECT qn FROM _impact_seeds) ORDER BY qualified_name")?
        .query_map([], node)?
        .collect::<rusqlite::Result<_>>()?;
    let query = "FROM _impact_best b JOIN nodes n ON n.qualified_name=b.node_qn WHERE b.node_qn NOT IN(SELECT qn FROM _impact_seeds) AND n.extra NOT LIKE '%\"verilog_kind\"%'";
    let total = conn.query_row(&format!("SELECT count(*) {query}"), [], |r| {
        r.get::<_, i64>(0)
    })? as usize;
    let impacted = conn
        .prepare(&format!(
            "SELECT n.*,b.score AS impact_score {query} ORDER BY score DESC, b.node_qn LIMIT ?"
        ))?
        .query_map([cap as i64], |r| {
            let mut n = node(r)?;
            let score: f64 = r.get("impact_score")?;
            n["impact_score"] = json!(
                format!("{score:.4}")
                    .parse::<f64>()
                    .expect("finite impact score")
            );
            Ok(n)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut seen = HashSet::new();
    let impacted_files = impacted
        .iter()
        .map(|n| text(n, "file_path"))
        .filter(|file| seen.insert(*file))
        .map(str::to_owned)
        .collect();
    let unresolved = conn.query_row(
        "SELECT count(*) FROM edges WHERE kind IN('CALLS','REFERENCES')
           AND target_qualified IN(
               SELECT name FROM nodes WHERE qualified_name IN(SELECT qn FROM _impact_seeds) AND kind!='File')
           AND coalesce(target_resolution, CASE WHEN EXISTS(
               SELECT 1 FROM nodes WHERE qualified_name=edges.target_qualified)
               THEN 'direct' ELSE 'unresolved' END)='unresolved'",
        [],
        |r| r.get(0),
    )?;
    Ok(Radius {
        changed,
        impacted,
        files: impacted_files,
        edges: Vec::new(),
        total,
        unresolved,
        resolved,
        unmatched,
    })
}

fn resolve_paths(
    conn: &Connection,
    root: &Path,
    inputs: &[String],
) -> Result<(Vec<String>, Vec<String>)> {
    if inputs.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut resolved = Vec::new();
    let mut unmatched = Vec::new();
    let mut seen = HashSet::new();
    conn.execute_batch(
        "CREATE TEMP TABLE _impact_paths AS
         SELECT file_path, lower(file_path) AS folded FROM (SELECT DISTINCT file_path FROM nodes)",
    )?;
    let mut files = conn.prepare(
        "SELECT file_path FROM _impact_paths
         WHERE substr(folded, -length(?1))=lower(?1) ORDER BY file_path",
    )?;
    for f in inputs {
        let raw = f.replace('\\', "/");
        let path = Path::new(&raw);
        let alternate = if path.is_absolute() {
            path.strip_prefix(root).unwrap_or(path).to_path_buf()
        } else {
            root.join(path)
        };
        let mut found = false;
        for cand in [raw, alternate.to_string_lossy().into_owned()] {
            for p in files.query_map([cand], |r| r.get::<_, String>(0))? {
                let p = p?;
                found = true;
                if seen.insert(p.clone()) {
                    resolved.push(p);
                }
            }
        }
        if !found && !unmatched.contains(f) {
            unmatched.push(clean(f).replace('\n', " "));
        }
    }
    Ok((resolved, unmatched))
}

fn seed(conn: &Connection, resolved: &[String]) -> Result<()> {
    conn.execute_batch("CREATE TEMP TABLE _impact_seeds(qn TEXT PRIMARY KEY);
        CREATE TEMP TABLE _impact_best(node_qn TEXT PRIMARY KEY,score REAL);
        CREATE TEMP TABLE _impact_policies(kind TEXT PRIMARY KEY,weight REAL,direction TEXT);
        INSERT INTO _impact_policies VALUES('CALLS',1,'incoming'),('INHERITS',0.9,'incoming'),('OVERRIDES',0.9,'incoming'),('IMPLEMENTS',0.9,'incoming'),('TESTED_BY',0.7,'outgoing'),('REFERENCES',0.6,'incoming'),('DEPENDS_ON',0.6,'incoming'),('IMPORTS_FROM',0.5,'incoming'),('CONTAINS',0.3,'none');")?;
    let json_files = serde_json::to_string(resolved)?;
    conn.execute("INSERT INTO _impact_seeds SELECT qualified_name FROM nodes WHERE file_path IN(SELECT value FROM json_each(?1))",[&json_files])?;
    conn.execute("INSERT OR IGNORE INTO _impact_seeds SELECT j.value FROM nodes n,json_each(n.extra,'$.csharp_namespaces') j WHERE n.kind='File' AND n.language='csharp' AND j.type='text' AND n.file_path IN(SELECT value FROM json_each(?1))",[&json_files])?;
    let mut seed_tree = conn.prepare(
        "INSERT OR IGNORE INTO _impact_seeds SELECT ?1 WHERE EXISTS(
             SELECT 1 FROM edges WHERE kind='IMPORTS_FROM' AND target_qualified=?1
               AND json_extract(extra,'$.import_scope')='tree')",
    )?;
    let mut seen = HashSet::new();
    for f in resolved {
        for dir in Path::new(f)
            .ancestors()
            .skip(2)
            .take(12)
            .filter_map(Path::to_str)
        {
            if seen.insert(dir) {
                seed_tree.execute([dir])?;
            }
        }
    }
    conn.execute_batch("INSERT INTO _impact_best SELECT qn,1.0 FROM _impact_seeds;")?;
    Ok(())
}

fn expand(conn: &Connection, depth: usize, direct: bool) -> Result<()> {
    if depth == 0 {
        return Ok(());
    }
    let decay = config("CRG_IMPACT_DEPTH_DECAY", 0.6);
    let floor = config("CRG_IMPACT_SCORE_FLOOR", 0.05);
    if std::env::var("CRG_BFS_ENGINE").as_deref() == Ok("networkx") {
        return memory::expand(conn, depth, direct, decay, floor);
    }
    conn.execute_batch(
        "CREATE TEMP TABLE _impact_frontier(node_qn TEXT PRIMARY KEY,score REAL);
         CREATE TEMP TABLE _impact_next(node_qn TEXT PRIMARY KEY,score REAL);
         CREATE TEMP TABLE _impact_frontier_dirs(dir TEXT PRIMARY KEY,score REAL);
         INSERT INTO _impact_frontier SELECT * FROM _impact_best;",
    )?;
    let mut frontier = conn.prepare(
        "SELECT n.file_path,f.score FROM _impact_frontier f
         JOIN nodes n ON n.qualified_name=f.node_qn AND n.kind='File'",
    )?;
    let mut directory = conn.prepare(
        "INSERT INTO _impact_frontier_dirs VALUES(?1,?2)
         ON CONFLICT(dir) DO UPDATE SET score=max(score,excluded.score)",
    )?;
    let mut step = conn.prepare(include_str!("../impact_step.sql"))?;
    for _ in 0..depth {
        conn.execute_batch("DELETE FROM _impact_next; DELETE FROM _impact_frontier_dirs;")?;
        let mut rows = frontier.query([])?;
        while let Some(r) = rows.next()? {
            let path: String = r.get(0)?;
            let score: f64 = r.get(1)?;
            if let Some(p) = Path::new(&path).parent().and_then(Path::to_str) {
                directory.execute(params![p, score])?;
            }
        }
        step.execute(params![decay, direct, floor])?;
        conn.execute("DELETE FROM _impact_next WHERE score<=coalesce((SELECT score FROM _impact_best WHERE _impact_best.node_qn=_impact_next.node_qn),0)",[])?;
        if !conn.query_row("SELECT EXISTS(SELECT 1 FROM _impact_next)", [], |r| {
            r.get::<_, bool>(0)
        })? {
            break;
        }
        conn.execute_batch("INSERT OR REPLACE INTO _impact_best SELECT * FROM _impact_next;DELETE FROM _impact_frontier;INSERT INTO _impact_frontier SELECT * FROM _impact_next;")?;
    }
    Ok(())
}

fn collect_edges(
    conn: &Connection,
    changed: &[Value],
    impacted: &[Value],
    direct: bool,
) -> Result<Vec<Value>> {
    conn.execute_batch("CREATE TEMP TABLE _impact_kept(qn TEXT PRIMARY KEY);INSERT INTO _impact_kept SELECT qn FROM _impact_seeds")?;
    let mut keep = conn.prepare("INSERT OR IGNORE INTO _impact_kept VALUES(?)")?;
    for n in impacted {
        keep.execute([text(n, "qualified_name")])?;
    }
    let mut edges = conn
        .prepare(
            "SELECT e.* FROM edges e
         WHERE source_qualified IN(SELECT qn FROM _impact_kept)
           AND target_qualified IN(SELECT qn FROM _impact_kept) ORDER BY source_qualified,id",
        )?
        .query_map([], |r| Ok(crate::cli::query::edge(r)?.wire))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut imports = conn.prepare(
        "SELECT e.* FROM edges e
         WHERE source_qualified IN(SELECT qn FROM _impact_kept)
           AND target_qualified=?1 AND kind='IMPORTS_FROM'
           AND (json_extract(extra,'$.import_scope')='tree'
                OR (?2 AND json_extract(extra,'$.import_scope')='package'))
         ORDER BY id",
    )?;
    let mut seen_dirs = HashSet::new();
    let mut seen_edges = edges
        .iter()
        .map(|e| e["id"].as_i64())
        .collect::<HashSet<_>>();
    for f in changed
        .iter()
        .chain(impacted)
        .map(|n| text(n, "file_path"))
        .collect::<HashSet<_>>()
    {
        for (depth, p) in Path::new(f).ancestors().skip(1).take(13).enumerate() {
            let package = depth == 0;
            if !seen_dirs.insert((p.as_os_str(), package)) {
                continue;
            }
            for e in imports.query_map(params![p.to_string_lossy(), package], |r| {
                Ok(crate::cli::query::edge(r)?.wire)
            })? {
                let e = e?;
                if seen_edges.insert(e["id"].as_i64()) {
                    edges.push(e);
                }
            }
        }
    }
    if direct {
        edges.retain(|e| e["target_resolution"] != "unresolved");
    }
    Ok(edges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_suffixes_preserve_literal_characters_and_first_match_order() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE nodes(file_path TEXT);
             INSERT INTO nodes VALUES ('/repo/sub/F_%.py'),('/a/sub/f_%.PY'),
                ('/a/sub/f_%.PY'),('/repo/sub/foo.py'),('/repo/other.py');",
        )?;
        let inputs = [
            "/repo/sub/F_%.py",
            "sub\\f_%.py",
            "other.py",
            "missing",
            "missing",
        ]
        .map(str::to_owned);
        let (resolved, unmatched) = resolve_paths(&db, Path::new("/repo"), &inputs)?;
        assert_eq!(
            resolved,
            ["/repo/sub/F_%.py", "/a/sub/f_%.PY", "/repo/other.py"]
        );
        assert_eq!(unmatched, ["missing"]);
        Ok(())
    }

    #[test]
    fn score_order_and_file_dedup_survive_the_node_cap() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../../canonical/schema.sql"))?;
        db.execute_batch(
            "INSERT INTO nodes(kind,name,qualified_name,file_path,updated_at) VALUES
             ('Function','lib','lib','/r/lib.py',0),('Function','b','b','/r/z.py',0),
             ('Function','a','a','/r/z.py',0),('Function','c','c','/r/a.py',0),
             ('Function','d','d','/r/d.py',0);
             INSERT INTO edges(kind,source_qualified,target_qualified,file_path,updated_at) VALUES
             ('CALLS','b','lib','/r/z.py',0),('CALLS','a','lib','/r/z.py',0),
             ('CALLS','d','a','/r/d.py',0),('CALLS','c','b','/r/a.py',0);",
        )?;
        let r = run(&db, Path::new("/r"), &["lib.py".to_owned()], 2, 3, true)?;
        assert_eq!(r.total, 4);
        assert_eq!(
            r.impacted
                .iter()
                .map(|n| text(n, "name"))
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert_eq!(r.files, ["/r/z.py", "/r/a.py"]);
        assert_eq!(
            r.edges
                .iter()
                .map(|e| text(e, "source"))
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        Ok(())
    }
}
