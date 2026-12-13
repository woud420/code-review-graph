use super::*;
use std::{
    collections::{VecDeque, hash_map::Entry},
    rc::Rc,
};

const CERTAINTY: [&str; 3] = ["direct", "unique_name", "shared_name"];
const VISITS: usize = 200_000;
const MAX_CANDIDATES: usize = 10;
const NAME_CACHE_LIMIT: usize = 1024;

struct Step {
    from: Rc<str>,
    kind: String,
    file: String,
    line: i64,
    confidence: Option<f64>,
    outside_source: bool,
}

#[derive(Clone)]
struct Hop {
    edge: Rc<Step>,
    to: Rc<str>,
    rank: usize,
}

struct Pending {
    edge: Rc<Step>,
    target: String,
    extra: Option<String>,
}

#[derive(Default)]
struct Outgoing {
    hops: Vec<Hop>,
    pending: Vec<Pending>,
    language: String,
}

fn extra(raw: Option<&str>) -> Value {
    raw.and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default()
}

fn order(hops: &mut [Hop]) {
    // The stable sort preserves kind priority and insertion order for ties.
    hops.sort_by(|a, b| (a.rank, &a.to, a.edge.line).cmp(&(b.rank, &b.to, b.edge.line)));
}

impl Outgoing {
    fn read(conn: &Connection, source: &Rc<str>) -> Result<Self> {
        let mut statement = conn.prepare_cached(
            "WITH allowed(kind, priority) AS (VALUES
                 ('CALLS', 0), ('REFERENCES', 1), ('INHERITS', 2),
                 ('IMPLEMENTS', 3), ('IMPORTS_FROM', 4), ('CONTAINS', 5)
             )
             SELECT e.kind, e.target_qualified, e.file_path, coalesce(e.line, 0), e.confidence,
                    e.extra, src.language, dst.id IS NOT NULL, e.file_path != src.file_path
             FROM allowed JOIN edges e ON e.kind = allowed.kind
             JOIN nodes src ON src.qualified_name = e.source_qualified
             LEFT JOIN nodes dst ON dst.qualified_name = e.target_qualified
             WHERE e.source_qualified = ?1
             ORDER BY allowed.priority, e.id",
        )?;
        let mut rows = statement.query([source.as_ref()])?;
        let mut out = Self::default();
        while let Some(row) = rows.next()? {
            let kind: String = row.get(0)?;
            let direct: bool = row.get(7)?;
            if !direct && matches!(kind.as_str(), "IMPORTS_FROM" | "CONTAINS") {
                continue;
            }
            if kind == "IMPORTS_FROM"
                && extra(row.get::<_, Option<String>>(5)?.as_deref())["import_context"]
                    == "type_only"
            {
                continue;
            }
            let edge = Rc::new(Step {
                from: Rc::clone(source),
                kind,
                file: row.get(2)?,
                line: row.get(3)?,
                confidence: row.get(4)?,
                outside_source: row.get(8)?,
            });
            if direct {
                out.hops.push(Hop {
                    edge,
                    to: Rc::from(row.get_ref(1)?.as_str()?),
                    rank: 0,
                });
            } else {
                if out.pending.is_empty() {
                    out.language = row.get::<_, Option<String>>(6)?.unwrap_or_default();
                }
                out.pending.push(Pending {
                    edge,
                    target: row.get(1)?,
                    extra: row.get(5)?,
                });
            }
        }
        order(&mut out.hops);
        Ok(out)
    }

    fn hops(
        &mut self,
        conn: &Connection,
        names: &mut HashMap<String, Vec<Value>>,
        include_guesses: bool,
    ) -> Result<&[Hop]> {
        if !include_guesses {
            let direct = self.hops.partition_point(|hop| hop.rank == 0);
            return Ok(&self.hops[..direct]);
        }
        let direct = self.hops.len();
        for pending in std::mem::take(&mut self.pending) {
            let (rank, targets) = pending.candidates(conn, &self.language, names)?;
            for to in targets {
                self.hops.push(Hop {
                    edge: Rc::clone(&pending.edge),
                    to,
                    rank,
                });
            }
        }
        order(&mut self.hops[direct..]);
        Ok(&self.hops)
    }
}

impl Pending {
    fn candidates(
        &self,
        conn: &Connection,
        language: &str,
        names: &mut HashMap<String, Vec<Value>>,
    ) -> Result<(usize, Vec<Rc<str>>)> {
        let extra = extra(self.extra.as_deref());
        for prefix in ["ambiguous", "unresolved"] {
            if let Some(list) = extra[format!("{prefix}_targets")].as_array() {
                let mut targets = Vec::new();
                if list.len() <= MAX_CANDIDATES
                    && extra[format!("{prefix}_target_count")]
                        .as_u64()
                        .unwrap_or(0)
                        <= MAX_CANDIDATES as u64
                {
                    let mut exists = conn.prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM nodes WHERE qualified_name=?1 AND is_test=0)",
                    )?;
                    for name in list.iter().filter_map(Value::as_str) {
                        if exists.query_row([name], |r| r.get::<_, bool>(0))? {
                            targets.push(Rc::from(clean(name)));
                        }
                    }
                }
                return Ok((2, targets));
            }
        }
        if self.target.contains("::") || terms::BUILTINS.contains(&self.target.as_str()) {
            return Ok((2, Vec::new()));
        }
        // Receiver evidence belongs to the call site, so only cache the raw lookup.
        let uncached;
        let options = if let Some(found) = names.get(&self.target) {
            found
        } else {
            let matches = nodes(conn, "name=?1 AND kind!='File' AND is_test=0", &self.target)?;
            if names.len() < NAME_CACHE_LIMIT && matches.len() <= MAX_CANDIDATES {
                names.entry(self.target.clone()).or_insert(matches)
            } else {
                uncached = matches;
                &uncached
            }
        };
        let targets: Vec<_> = options
            .iter()
            .filter(|n| {
                relationships::compatible(language, text(n, "language"))
                    && relationships::receiver_admits(&extra, n)
            })
            .take(MAX_CANDIDATES + 1)
            .map(|n| Rc::from(text(n, "qualified_name")))
            .collect();
        Ok(match targets.len() {
            1 => (1, targets),
            0..=MAX_CANDIDATES => (2, targets),
            _ => (2, Vec::new()),
        })
    }
}

enum Route {
    Found(Vec<Hop>),
    Incomplete,
    Absent,
}

#[derive(Default)]
struct Search {
    outgoing: HashMap<Rc<str>, Outgoing>,
    names: HashMap<String, Vec<Value>>,
}

impl Search {
    fn next(
        &mut self,
        conn: &Connection,
        source: &Rc<str>,
        include_guesses: bool,
    ) -> Result<&[Hop]> {
        let outgoing = match self.outgoing.entry(Rc::clone(source)) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => e.insert(Outgoing::read(conn, source)?),
        };
        outgoing.hops(conn, &mut self.names, include_guesses)
    }

    fn route(&mut self, conn: &Connection, start: &str, finish: &str) -> Result<Route> {
        let start: Rc<str> = Rc::from(start);
        for tier in 0..CERTAINTY.len() {
            let mut queue = VecDeque::from([Rc::clone(&start)]);
            let mut previous = HashMap::from([(Rc::clone(&start), None)]);
            for _ in 0..VISITS {
                let Some(current) = queue.pop_front() else {
                    break;
                };
                for hop in self.next(conn, &current, tier > 0)? {
                    if hop.rank > tier {
                        break;
                    }
                    let Entry::Vacant(entry) = previous.entry(Rc::clone(&hop.to)) else {
                        continue;
                    };
                    entry.insert(Some(hop.clone()));
                    if hop.to.as_ref() == finish {
                        let mut path = Vec::new();
                        let mut current = finish;
                        while let Some(Some(h)) = previous.get(current) {
                            path.push(h.clone());
                            current = &h.edge.from;
                        }
                        path.reverse();
                        return Ok(Route::Found(path));
                    }
                    queue.push_back(Rc::clone(&hop.to));
                }
            }
            if !queue.is_empty() {
                return Ok(Route::Incomplete);
            }
        }
        Ok(Route::Absent)
    }
}

pub(super) fn run(
    conn: &Connection,
    root: &Path,
    q: &Query,
    finish: &str,
    description: &str,
    minimal: bool,
) -> Result<Value> {
    let mut ends = Vec::new();
    for (which, input) in [("target", q.target.as_str()), ("to", finish)] {
        match select(conn, root, input, minimal, 5)? {
            Selection::Found(n, _, _) => ends.push(n),
            Selection::Absent => {
                return Ok(
                    json!({"status":"not_found","endpoint":which,"summary":format!("No node found matching {which} '{input}'."),"confidence":empty_confidence(conn,root,input,None,"path_to")?}),
                );
            }
            Selection::Ambiguous(v) => {
                let count = v["candidate_count"].as_u64().unwrap_or(0);
                let mut response = json!({"status":"ambiguous","endpoint":which,"summary":format!("{which} '{input}' matches {count} node(s). Re-run with a qualified_name from candidates."),"candidates":v["candidates"],"candidate_count":count,"candidates_truncated":v["candidates_truncated"],"hint":format!("Use a qualified_name from candidates as {which}.")});
                if !minimal {
                    response["disambiguation"] = v["candidates"].clone();
                }
                return Ok(response);
            }
        }
    }
    let from = text(&ends[0], "qualified_name");
    let to = text(&ends[1], "qualified_name");
    let prefix = format!("{}/", root.display());
    let relative = |s: &str| clean(s.strip_prefix(&prefix).unwrap_or(s));
    let mut out = json!({"status":"ok","pattern":"path_to","target":from,"to":to,"description":description,"result_count":0,"results_omitted":0,"results":[]});
    if from == to {
        out["summary"] = json!("target and to are the same node, so there are no hops.");
        return Ok(out);
    }
    let mut search = Search::default();
    match search.route(conn, from, to)? {
        Route::Incomplete => {
            out["search_incomplete"] = json!(true);
            out["summary"] = json!(format!(
                "The search stopped after {VISITS} nodes without reaching '{}', so a route may still exist. Try nearer ends.",
                relative(to)
            ));
        }
        Route::Absent => {
            let mut msg = format!(
                "No route from '{}' to '{}' through calls, references, inheritance, imports or containment. Callbacks and dynamic dispatch are not in the graph, so this does not prove there is none.",
                relative(from),
                relative(to)
            );
            out["summary"] = json!(msg);
            if matches!(search.route(conn, to, from)?, Route::Found(_)) {
                out["reverse_route_exists"] = json!(true);
                msg.push_str(" There is a route the other way: swap target and to.");
            }
            out["summary"] = json!(msg);
            out["confidence"] = json!(empty_confidence(
                conn,
                root,
                &q.target,
                Some(&ends[0]),
                "path_to"
            )?);
        }
        Route::Found(hops) => {
            let mut weakest = &hops[0];
            for hop in &hops[1..] {
                if hop.rank > weakest.rank
                    || (hop.rank == weakest.rank && hop.edge.confidence < weakest.edge.confidence)
                {
                    weakest = hop;
                }
            }
            let render = |hop: &Hop| -> Result<Value> {
                let edge = &hop.edge;
                let mut row = if minimal {
                    json!({"from":relative(&edge.from),"to":relative(&hop.to),"kind":edge.kind,"line":edge.line,"certainty":CERTAINTY[hop.rank]})
                } else {
                    json!({"from":clean(&edge.from),"to":clean(&hop.to),"kind":edge.kind,"file_path":edge.file,"line":edge.line,"certainty":CERTAINTY[hop.rank]})
                };
                if minimal {
                    if edge.outside_source {
                        row["file"] = json!(relative(&edge.file));
                    }
                } else if let Some(score) = edge.confidence.filter(|f| *f < 1.) {
                    row["confidence"] = json!(format!("{score:.2}").parse::<f64>()?);
                }
                Ok(row)
            };
            let results = hops
                .iter()
                .take(30)
                .map(render)
                .collect::<Result<Vec<_>>>()?;
            out["result_count"] = json!(hops.len());
            out["results_omitted"] = json!(hops.len() - results.len());
            out["results"] = json!(results);
            out["certainty"] = json!(CERTAINTY[weakest.rank]);
            out["weakest_hop"] = render(weakest)?;
            out["summary"] = json!(format!(
                "'{}' reaches '{}' in {} hop(s); weakest hop: {}.",
                relative(from),
                relative(to),
                hops.len(),
                CERTAINTY[weakest.rank]
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_hops_break_ties_by_kind_then_id() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../canonical/schema.sql"))?;
        db.execute_batch(
            r#"INSERT INTO nodes(kind,name,qualified_name,file_path,updated_at) VALUES
               ('Function','start','start','app.ts',0), ('Function','end','end','app.ts',0);
               INSERT INTO edges(id,kind,source_qualified,target_qualified,file_path,line,extra,updated_at) VALUES
               (1,'REFERENCES','start','end','app.ts',5,'{}',0),
               (2,'CALLS','start','end','first.ts',5,'{}',0),
               (3,'CALLS','start','end','second.ts',5,'{}',0),
               (4,'IMPORTS_FROM','start','end','app.ts',1,'{"import_context":"type_only"}',0),
               (5,'TESTED_BY','start','end','app.ts',1,'{}',0),
               (6,'CALLS','missing','end','app.ts',1,'{}',0);"#,
        )?;
        let mut search = Search::default();
        let hops = search.next(&db, &Rc::from("start"), false)?;
        let files: Vec<_> = hops.iter().map(|h| h.edge.file.as_str()).collect();
        assert_eq!(files, ["first.ts", "second.ts", "app.ts"]);
        assert!(search.next(&db, &Rc::from("missing"), true)?.is_empty());
        Ok(())
    }

    #[test]
    fn unresolved_hops_keep_language_and_explicit_candidate_rules() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../canonical/schema.sql"))?;
        db.execute_batch(
            r#"INSERT INTO nodes(kind,name,qualified_name,file_path,language,updated_at) VALUES
               ('Function','start','start','app.ts','typescript',0),
               ('Function','render','ui.js::render','ui.js','javascript',0),
               ('Function','render','ui.py::render','ui.py','python',0);
               INSERT INTO edges(kind,source_qualified,target_qualified,file_path,extra,updated_at) VALUES
               ('CALLS','start','render','app.ts','{}',0),
               ('CONTAINS','start','render','app.ts','{}',0),
               ('REFERENCES','start','alias','app.ts','{"ambiguous_targets":["ui.py::render"]}',0);"#,
        )?;
        let mut search = Search::default();
        assert!(search.next(&db, &Rc::from("start"), false)?.is_empty());
        let hops = search.next(&db, &Rc::from("start"), true)?;
        let targets: Vec<_> = hops.iter().map(|h| (h.to.as_ref(), h.rank)).collect();
        assert_eq!(targets, [("ui.js::render", 1), ("ui.py::render", 2)]);
        Ok(())
    }

    #[test]
    fn stronger_routes_win_even_after_searching_with_guesses() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../canonical/schema.sql"))?;
        db.execute_batch(
            "INSERT INTO nodes(kind,name,qualified_name,file_path,updated_at) VALUES
             ('Function','start','start','a.py',0), ('Function','via','via','a.py',0),
             ('Function','finish','a.py::finish','a.py',0);
             INSERT INTO edges(kind,source_qualified,target_qualified,file_path,updated_at) VALUES
             ('CALLS','start','finish','a.py',0),
             ('CALLS','start','via','a.py',0),
             ('CALLS','via','a.py::finish','a.py',0);",
        )?;
        let mut search = Search::default();
        assert!(matches!(
            search.route(&db, "start", "missing")?,
            Route::Absent
        ));
        let Route::Found(hops) = search.route(&db, "start", "a.py::finish")? else {
            panic!("missing direct route");
        };
        assert_eq!(hops.len(), 2);
        assert_eq!(hops[0].to.as_ref(), "via");
        assert!(hops.iter().all(|hop| hop.rank == 0));
        Ok(())
    }

    #[test]
    fn repeated_bare_names_apply_each_receiver_and_explicit_candidate_limit() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../canonical/schema.sql"))?;
        db.execute_batch(
            r#"INSERT INTO nodes(kind,name,qualified_name,file_path,updated_at) VALUES
               ('Function','start','start','app.py',0),
               ('Function','render','a.py::render','a.py',0),
               ('Function','render','b.py::render','b.py',0);
               INSERT INTO edges(kind,source_qualified,target_qualified,file_path,extra,updated_at) VALUES
               ('CALLS','start','render','app.py','{"receiver_binding":"module","receiver_module":"b.py"}',0),
               ('CALLS','start','render','app.py','{"receiver_binding":"module","receiver_module":"a.py"}',0),
               ('CALLS','start','render','app.py','{"unresolved_targets":["a.py::render"],"unresolved_target_count":11}',0);"#
        )?;
        let mut search = Search::default();
        let hops = search.next(&db, &Rc::from("start"), true)?;
        let targets: Vec<_> = hops.iter().map(|h| (h.to.as_ref(), h.rank)).collect();
        assert_eq!(targets, [("a.py::render", 1), ("b.py::render", 1)]);
        Ok(())
    }
}
