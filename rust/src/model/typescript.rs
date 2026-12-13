use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) const CONSTRUCTOR_BINDINGS: &str = "rust_constructor_bindings";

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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub constructor_modules: BTreeMap<usize, Option<String>>,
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
