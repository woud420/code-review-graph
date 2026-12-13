use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SyntaxFacts {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub rust_module_items: BTreeSet<String>,
    // A local and an item with the same name can both be called on one line.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) rust_locals: BTreeMap<usize, usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_language: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_names: BTreeMap<String, super::LexicalName>,
    #[serde(default)]
    pub file: Value,
    #[serde(default)]
    pub notebook: Option<Notebook>,
    #[serde(default)]
    pub display_names: BTreeMap<String, String>,
    #[serde(default)]
    pub containers: BTreeMap<String, String>,
    pub declarations: BTreeMap<String, Definition>,
    pub edges: Vec<Edge>,
    pub sites: BTreeMap<usize, Vec<Site>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Notebook {
    pub kernel: String,
    pub lines: usize,
    pub languages: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Definition {
    #[serde(default)]
    pub returns: Option<String>,
    #[serde(default)]
    pub modifiers: Option<String>,
    pub decorators: Vec<String>,
    pub params: Option<String>,
    pub doc: Option<String>,
    pub extra: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Edge {
    pub kind: String,
    pub owner: String,
    pub target: String,
    pub line: usize,
    pub extra: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Site {
    pub caller: String,
    pub raw: String,
    pub target: Option<String>,
    pub extra: Value,
}

impl SyntaxFacts {
    pub fn site(&self, caller: &str, raw: &str, line: usize) -> Option<&Site> {
        self.sites
            .get(&line)?
            .iter()
            .find(|s| s.raw == raw && s.caller == caller)
    }
}

pub(crate) fn receiver_type(mut ty: &str) -> Option<&str> {
    for _ in 0..4 {
        ty = ty.trim().trim_start_matches(['\'', '"']);
        let raw = ty
            .split(|c: char| c != '.' && c != '_' && !c.is_alphanumeric())
            .next()?;
        let name = raw.rsplit('.').next()?;
        if matches!(name, "Optional" | "Annotated" | "Type") {
            ty = ty.split_once(['[', '<'])?.1;
            continue;
        }
        return (!matches!(
            name,
            "" | "Array"
                | "Collection"
                | "Dict"
                | "Iterable"
                | "List"
                | "Map"
                | "Mapping"
                | "MutableList"
                | "MutableMap"
                | "MutableMapping"
                | "ReadonlyArray"
                | "Sequence"
                | "Set"
                | "Tuple"
                | "Union"
                | "dict"
                | "frozenset"
                | "list"
                | "set"
                | "tuple"
                | "None"
                | "bool"
                | "boolean"
                | "float"
                | "int"
                | "number"
                | "str"
                | "string"
                | "unknown"
                | "void"
        ))
        .then_some(name);
    }
    None
}
