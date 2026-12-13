use anyhow::Result;
use rusqlite::{Connection, params};
use std::{collections::HashMap, path::Path};

type Links = HashMap<String, Vec<(String, f64)>>;

#[derive(Default)]
struct Adjacency {
    links: Links,
    importers: Links,
    directories: HashMap<String, String>,
}

impl Adjacency {
    fn load(conn: &Connection, direct: bool) -> Result<Self> {
        let mut graph = Self::default();
        let mut pairs = conn.prepare(include_str!("adjacency.sql"))?;
        let mut rows = pairs.query([direct])?;
        while let Some(row) = rows.next()? {
            let from = row.get_ref(0)?.as_str()?;
            let to = row.get_ref(1)?.as_str()?;
            let add = |links: &mut Links, src: &str, dst: &str, weight: Option<f64>| {
                if let Some(weight) = weight {
                    links
                        .entry(src.to_owned())
                        .or_default()
                        .push((dst.to_owned(), weight));
                }
            };
            add(&mut graph.links, to, from, row.get(2)?);
            add(&mut graph.links, from, to, row.get(3)?);
            add(&mut graph.importers, to, from, row.get(4)?);
        }
        if !graph.importers.is_empty() {
            let mut files =
                conn.prepare("SELECT qualified_name, file_path FROM nodes WHERE kind='File'")?;
            let mut rows = files.query([])?;
            while let Some(row) = rows.next()? {
                let file = Path::new(row.get_ref(1)?.as_str()?);
                if let Some(dir) = file.parent().and_then(Path::to_str)
                    && graph.importers.contains_key(dir)
                {
                    graph.directories.insert(row.get(0)?, dir.to_owned());
                }
            }
        }
        Ok(graph)
    }

    fn neighbors(&self, name: &str) -> impl Iterator<Item = &(String, f64)> {
        let scoped = self
            .directories
            .get(name)
            .and_then(|dir| self.importers.get(dir));
        self.links.get(name).into_iter().chain(scoped).flatten()
    }
}

pub(super) fn expand(
    conn: &Connection,
    depth: usize,
    direct: bool,
    decay: f64,
    floor: f64,
) -> Result<()> {
    let seeds = conn
        .prepare("SELECT qn FROM _impact_seeds")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    if seeds.is_empty() {
        return Ok(());
    }
    let graph = Adjacency::load(conn, direct)?;
    let mut best: HashMap<&str, f64> = seeds.iter().map(|s| (s.as_str(), 1.0)).collect();
    let mut frontier = best.clone();
    for _ in 0..depth {
        let mut next = HashMap::new();
        for (name, score) in frontier {
            for (other, weight) in graph.neighbors(name) {
                let candidate = score * weight * decay;
                if candidate > floor
                    && candidate > best.get(other.as_str()).copied().unwrap_or_default()
                {
                    best.insert(other, candidate);
                    next.insert(other.as_str(), candidate);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    let mut insert = conn.prepare("INSERT OR IGNORE INTO _impact_best VALUES (?,?)")?;
    for (name, score) in best {
        insert.execute(params![name, score])?;
    }
    Ok(())
}
