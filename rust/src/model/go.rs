use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct GoFacts {
    pub declarations: BTreeMap<String, Definition>,
    pub imports: Vec<(usize, String)>,
    pub(crate) selectors: BTreeMap<usize, Vec<Selector>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) package: Option<Package>,
    // Key by call ordinal so two uses on one line can have different lexical bindings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) shadowed: BTreeMap<usize, usize>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) repeated: BTreeMap<usize, usize>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) ambiguities: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(crate) struct Package {
    pub name: String,
    pub constrained: bool,
    pub functions: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub aliases: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interfaces: Vec<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Definition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) result: Option<String>,
    pub params: Option<String>,
    pub doc: Option<String>,
    pub extra: Value,
    pub bases: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Selector {
    pub(crate) caller: String,
    pub(crate) raw: String,
    pub(crate) receiver: String,
    pub own: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum Origin {
    Typed(String),
    Returned(String),
}

impl GoFacts {
    pub(crate) fn repeated_offsets<'a>(
        &self,
        calls: &'a [super::Call],
    ) -> BTreeMap<(&'a str, &'a str, usize), Vec<usize>> {
        let mut offsets = BTreeMap::new();
        for (&index, &offset) in &self.repeated {
            if !self.shadowed.contains_key(&index) {
                let call = &calls[index];
                let key = (call.caller.as_str(), call.callee.as_str(), call.line);
                offsets.entry(key).or_insert_with(Vec::new).push(offset);
            }
        }
        offsets
    }

    pub fn selector(&self, caller: &str, raw: &str, line: usize) -> Option<&Selector> {
        self.selectors
            .get(&line)?
            .iter()
            .find(|s| s.caller == caller && s.raw == raw)
    }

    pub fn evidence(&self, caller: &str, raw: &str, line: usize) -> Value {
        self.selector(caller, raw, line).map_or(Value::Null, |s| {
            if s.own {
                json!({"receiver":s.receiver,"go_method_receiver":true})
            } else {
                json!({"receiver":s.receiver})
            }
        })
    }

    pub(crate) fn ambiguity(&self, name: &str, root: &Path) -> Option<Value> {
        let files = self.ambiguities.get(name)?;
        let targets = files
            .iter()
            .take(20)
            .map(|file| format!("{}::{name}", root.join(file).display()))
            .collect::<Vec<_>>();
        Some(json!({
            "bare_call_target": name,
            "ambiguous_target_count": files.len(),
            "ambiguous_targets_truncated": files.len() > targets.len(),
            "ambiguous_targets": targets,
        }))
    }
}
