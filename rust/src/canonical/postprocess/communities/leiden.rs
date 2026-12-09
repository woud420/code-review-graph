use super::{Edge, Group, Node, backend};
use anyhow::Result;
use rusqlite::Transaction;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

fn weight(kind: &str) -> f64 {
    match kind {
        "CALLS" => 1.0,
        "INHERITS" => 0.8,
        "IMPLEMENTS" => 0.7,
        "DEPENDS_ON" => 0.6,
        "TESTED_BY" => 0.4,
        "CONTAINS" => 0.3,
        _ => 0.5,
    }
}

struct Vertices<'a> {
    ids: Vec<usize>,
    names: HashMap<&'a str, usize>,
}

impl<'a> Vertices<'a> {
    fn new(ids: Vec<usize>, nodes: &'a [Node]) -> Self {
        let names = ids
            .iter()
            .enumerate()
            .map(|(i, &n)| (nodes[n].qn.as_str(), i))
            .collect();
        Self { ids, names }
    }

    fn pairs(&self, edges: &[Edge], split: bool) -> (Vec<[i64; 2]>, Vec<f64>) {
        let mut pairs = Vec::new();
        let mut weights = Vec::new();
        let mut seen = HashSet::new();
        let mut largest = BTreeMap::<[i64; 2], f64>::new();
        for e in edges {
            let (Some(&a), Some(&b)) = (
                self.names.get(e.src.as_str()),
                self.names.get(e.dst.as_str()),
            ) else {
                continue;
            };
            if a == b {
                continue;
            }
            let pair = [a.min(b) as i64, a.max(b) as i64];
            let w = weight(&e.kind);
            if split {
                largest
                    .entry(pair)
                    .and_modify(|x| *x = x.max(w))
                    .or_insert(w);
            } else if seen.insert(pair) {
                pairs.push(pair);
                weights.push(w);
            }
        }
        if split {
            largest.into_iter().unzip()
        } else {
            (pairs, weights)
        }
    }

    fn clusters(
        &self,
        nodes: &[Node],
        edges: &[Edge],
        bare: &HashMap<&str, Option<&str>>,
        resolution: f64,
        split: bool,
    ) -> Result<Vec<Vec<usize>>> {
        let (pairs, weights) = self.pairs(edges, split);
        if pairs.is_empty() {
            return Ok(vec![]);
        }
        let membership = backend::partition(self.ids.len(), &pairs, &weights, resolution)?;
        let n = membership.iter().max().unwrap() + 1;
        let resolve = |name: &str| {
            self.names
                .get(name)
                .copied()
                .or_else(|| bare.get(name).and_then(|q| self.names.get((*q)?)).copied())
        };
        let is_test = |i: usize| {
            let n = &nodes[self.ids[i]];
            n.test || n.kind == "Test"
        };
        let mut targets = HashMap::<usize, BTreeSet<usize>>::new();
        for e in edges.iter().filter(|e| e.kind == "TESTED_BY") {
            let (Some(a), Some(b)) = (resolve(&e.src), resolve(&e.dst)) else {
                continue;
            };
            match (is_test(a), is_test(b)) {
                (true, false) => {
                    targets.entry(a).or_default().insert(b);
                }
                (false, true) => {
                    targets.entry(b).or_default().insert(a);
                }
                _ => {}
            }
        }
        let mut moved = membership.clone();
        for (subject, tested) in targets {
            let mut votes = BTreeMap::<usize, usize>::new();
            for i in tested {
                *votes.entry(membership[i]).or_default() += 1;
            }
            let highest = votes.values().max().copied().unwrap_or(0);
            if votes.get(&membership[subject]) != Some(&highest) {
                moved[subject] = *votes.iter().find(|&(_, v)| *v == highest).unwrap().0;
            }
        }
        let mut original = vec![Vec::new(); n];
        for (i, &c) in membership.iter().enumerate() {
            original[c].push(i);
        }
        let mut out = vec![Vec::new(); n];
        for i in original.into_iter().flatten() {
            out[moved[i]].push(self.ids[i]);
        }
        Ok(out.into_iter().filter(|c| !c.is_empty()).collect())
    }
}

pub(super) fn detect(tx: &Transaction<'_>, nodes: &[Node]) -> Result<Option<Vec<Group>>> {
    // The first edge encountered per unordered pair determines its weight.
    // Match the reference projection so SQLite chooses the same covering index.
    let edges = tx
        .prepare("SELECT kind,source_qualified,target_qualified FROM edges")?
        .query_map([], |r| {
            Ok(Edge {
                kind: r.get(0)?,
                src: r.get(1)?,
                dst: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let all = Vertices::new(
        nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.kind != "File")
            .map(|(i, _)| i)
            .collect(),
        nodes,
    );
    let mut bare = HashMap::new();
    for &i in &all.ids {
        bare.entry(nodes[i].name.as_str())
            .and_modify(|q| *q = None)
            .or_insert(Some(nodes[i].qn.as_str()));
    }
    let resolution = (1.0 / (all.ids.len().max(10) as f64).log10()).max(0.05);
    let clusters = all.clusters(nodes, &edges, &bare, resolution, false)?;
    if clusters.is_empty() {
        return Ok(None);
    }
    let groups: Vec<_> = clusters
        .into_iter()
        .filter(|ids| ids.len() >= 2)
        .map(|ids| Group::new(format!("Community of {} nodes", ids.len()), ids, nodes))
        .collect();
    let threshold = (groups.iter().map(|g| g.members.len()).sum::<usize>() / 4).max(10);
    let mut result = Vec::new();
    let mut next_id = 1;
    for parent in groups {
        if parent.members.len() > threshold {
            let mut ids = parent.members.clone();
            ids.sort_unstable();
            let children = Vertices::new(ids, nodes).clusters(nodes, &edges, &bare, 0.5, true)?;
            if children.len() > 1 {
                for ids in children {
                    let mut group = Group::new(format!("Split from {}", parent.name), ids, nodes);
                    if group.name == "cluster" {
                        group.name = format!("{}-{next_id}", parent.name);
                    }
                    group.language.clone_from(&parent.language);
                    group.split_id = Some(next_id);
                    group.level = 1;
                    result.push(group);
                    next_id += 1;
                }
                continue;
            }
        }
        result.push(parent);
    }
    Ok(Some(result))
}
