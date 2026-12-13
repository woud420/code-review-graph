use super::{Resolver, Target};
use crate::model::syntax::Edge;
use anyhow::Result;
use rusqlite::{Connection, Transaction, params};
use std::collections::{BTreeMap, HashMap};

pub(crate) const TYPE_BINDINGS: &str = "rust_type_bindings";
pub(crate) type Links = BTreeMap<usize, Option<Target>>;
type Declaration<'a> = (&'a str, &'a str);

fn managed(edge: &Edge) -> bool {
    match edge.kind.as_str() {
        "INHERITS" => edge.extra.get("base_key").is_some(),
        "REFERENCES" => edge.extra["csharp_reference_kind"] == "signature",
        _ => false,
    }
}

#[derive(Default)]
struct Classes<'a> {
    java: HashMap<String, Option<Declaration<'a>>>,
    cpp: HashMap<&'a str, Option<Declaration<'a>>>,
}

fn insert<'a, K: std::hash::Hash + Eq>(
    entries: &mut HashMap<K, Option<Declaration<'a>>>,
    name: K,
    target: Declaration<'a>,
) {
    entries
        .entry(name)
        .and_modify(|hit| *hit = None)
        .or_insert(Some(target));
}

impl<'a> Classes<'a> {
    fn collect(resolver: &'a Resolver) -> Self {
        let mut classes = Self::default();
        for (file, module) in &resolver.modules {
            if file.ends_with(".java") {
                for symbol in module.facts.symbols.iter().filter(|s| s.kind == "Class") {
                    let Some(def) = module.facts.syntax.declarations.get(&symbol.name) else {
                        continue;
                    };
                    let name = match def.extra["java_package"].as_str() {
                        Some(package) => format!("{package}.{}", symbol.name),
                        None => symbol.name.clone(),
                    };
                    insert(&mut classes.java, name, (file, &symbol.name));
                }
            }
            for class in &module.facts.cfamily.declarations {
                if let Some(key) = &class.type_path {
                    insert(&mut classes.cpp, key.as_str(), (file, &class.identity));
                }
            }
        }
        classes
    }

    fn base(&self, file: &str, edge: &Edge, siblings: &[Edge]) -> Option<Declaration<'a>> {
        let ty = edge.extra["base_key"].as_str()?;
        if file.ends_with(".java") {
            if let Some(hit) = self.java.get(ty) {
                return *hit;
            }
            let name = edge.extra["wildcard_base"].as_str()?;
            let mut hits = siblings
                .iter()
                .filter(|e| e.kind == "IMPORTS_FROM")
                .filter_map(|e| e.target.strip_suffix('*'))
                .filter_map(|prefix| self.java.get(&format!("{prefix}{name}")));
            let first = (*hits.next()?)?;
            return hits.all(|other| *other == Some(first)).then_some(first);
        }
        if let Some(global) = ty.strip_prefix('.') {
            return *self.cpp.get(global)?;
        }
        let mut scope = edge.extra["scope"].as_str()?;
        while let Some((parent, _)) = scope.rsplit_once('.') {
            if let Some(hit) = self.cpp.get(format!("{parent}.{ty}").as_str()) {
                return *hit;
            }
            scope = parent;
        }
        *self.cpp.get(ty)?
    }
}

// Edge positions refer to the source snapshot. Keeping the spelling there and
// caching links separately allows a deleted declaration to bind again later.
pub(super) fn bind(resolver: &Resolver, tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS type_links(file TEXT PRIMARY KEY, links TEXT NOT NULL);
         DELETE FROM type_links;",
    )?;
    let mut write = tx.prepare("INSERT INTO type_links VALUES(?,?)")?;
    let mut fingerprints = BTreeMap::new();
    let mut classes = None;
    for (file, module) in &resolver.modules {
        let edges = &module.facts.syntax.edges;
        let mut links = Links::new();
        for (idx, edge) in edges.iter().enumerate().filter(|(_, e)| managed(e)) {
            let target = if file.ends_with(".cs") {
                let key = edge.extra["base_key"].as_str().unwrap_or(&edge.target);
                resolver.csharp_type(file, &edge.owner, key, &edge.extra)
            } else {
                classes
                    .get_or_insert_with(|| Classes::collect(resolver))
                    .base(file, edge, edges)
                    .map(|(path, name)| (path.to_owned(), name.to_owned()))
            };
            links.insert(idx, target);
        }
        if !links.is_empty() {
            let json = serde_json::to_string(&links)?;
            fingerprints.insert(file, blake3::hash(json.as_bytes()).to_hex().to_string());
            write.execute(params![file, json])?;
        }
    }
    if fingerprints.is_empty() {
        tx.execute("DELETE FROM metadata WHERE key=?", [TYPE_BINDINGS])?;
    } else {
        tx.execute(
            "INSERT OR REPLACE INTO metadata(key,value) VALUES(?,?)",
            params![TYPE_BINDINGS, serde_json::to_string(&fingerprints)?],
        )?;
    }
    Ok(())
}

pub(crate) fn read(db: &Connection, file: &str, edges: &[Edge]) -> Result<Links> {
    if !edges.iter().any(managed) {
        return Ok(Links::new());
    }
    let row: String = db
        .prepare_cached("SELECT links FROM type_links WHERE file=?")?
        .query_row([file], |r| r.get(0))?;
    Ok(serde_json::from_str(&row)?)
}
