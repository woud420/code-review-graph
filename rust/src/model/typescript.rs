use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct TypeScriptFacts {
    #[serde(default)]
    pub named_default_export: bool,
    #[serde(default)]
    pub imports: Vec<ModuleImport>,
    pub containers: BTreeMap<String, String>,
    pub kinds: BTreeMap<String, Value>,
    pub bases: BTreeMap<String, Vec<String>>,
    pub references: Vec<(String, String, usize)>,
    pub members: Vec<(String, String, usize, Value)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModuleImport {
    pub module: String,
    pub line: usize,
    pub form: ImportForm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportForm {
    Statement,
    TypeOnly,
    InlineTypes,
    Require,
    Deferred,
}
