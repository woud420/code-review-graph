use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct RubyFacts {
    pub names: BTreeMap<String, RubyName>,
    pub imports: Vec<RubyImport>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RubyImport {
    pub form: String,
    pub module: String,
    pub line: usize,
    #[serde(default)]
    pub deferred: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RubyName {
    pub name: String,
    pub parent: Option<String>,
    pub container: String,
}
