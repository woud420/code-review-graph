mod receivers;

use super::{Module, Target};
use crate::model::{Call, go::Package};
use anyhow::Result;
use rusqlite::{Transaction, params};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

struct Declaration<'a> {
    file: &'a str,
    function: bool,
    constrained: bool,
}

pub(super) struct Bindings<'a> {
    file: &'a str,
    module: &'a Module,
    targets: HashMap<&'a str, Option<&'a str>>,
    receivers: &'a receivers::Receivers<'a>,
}

impl Bindings<'_> {
    pub(super) fn resolve(&self, index: usize, call: &Call) -> Option<Target> {
        let go = &self.module.facts.go;
        let name = &call.callee;
        if name.contains('.') {
            let selector = go.selector(&call.caller, name, call.line)?;
            if selector.own {
                return (self.module.symbol_counts.get(name) == Some(&1))
                    .then(|| (self.file.into(), name.clone()));
            }
            return self
                .receivers
                .resolve(self.file, go.package.as_ref()?, selector);
        }
        if go.shadowed.contains_key(&index) {
            return None;
        }
        let target = self.targets.get(name.as_str())?.as_ref()?;
        Some(((*target).to_owned(), name.clone()))
    }
}

#[derive(Default)]
pub(super) struct Packages<'a> {
    receivers: receivers::Receivers<'a>,
    names: HashMap<(&'a Path, &'a str, &'a str), Vec<Declaration<'a>>>,
}

impl<'a> Packages<'a> {
    pub(super) fn collect(root: &Path, modules: &'a BTreeMap<String, Module>) -> Self {
        let mut index = Self {
            receivers: receivers::Receivers::collect(root, modules),
            ..Default::default()
        };
        for (file, module) in modules {
            let Some(package) = &module.facts.go.package else {
                continue;
            };
            let Some(folder) = Path::new(file).parent() else {
                continue;
            };
            for (name, function) in &package.functions {
                index
                    .names
                    .entry((folder, &package.name, name))
                    .or_default()
                    .push(Declaration {
                        file,
                        function: *function && module.symbol_counts.get(name) == Some(&1),
                        constrained: package.constrained,
                    });
            }
        }
        index
    }

    fn lookup(
        &self,
        file: &str,
        package: &Package,
        name: &str,
        ambiguities: &mut BTreeMap<String, Vec<String>>,
    ) -> Option<&'a str> {
        let declarations = self
            .names
            .get(&(Path::new(file).parent()?, &package.name, name))?;
        let tests = file.ends_with("_test.go");
        let visible = declarations
            .iter()
            .filter(|d| tests || !d.file.ends_with("_test.go"));
        let mut iter = visible.clone();
        let first = iter.next()?;
        if iter.next().is_none() {
            let supported = first.file == file || !first.constrained && !package.constrained;
            return (first.function && supported).then_some(first.file);
        }
        // Platform alternatives cannot disprove a call to a function in the same file.
        if let Some(local) = visible.clone().find(|d| d.file == file && d.function)
            && visible.clone().all(|d| d.file == file || d.constrained)
        {
            return Some(local.file);
        }
        let functions = visible
            .filter(|d| d.function)
            .map(|d| d.file.to_owned())
            .collect::<Vec<_>>();
        if functions.len() > 1 {
            ambiguities.insert(name.to_owned(), functions);
        }
        None
    }

    pub(super) fn bindings(
        &'a self,
        tx: &Transaction<'_>,
        file: &'a str,
        module: &'a Module,
    ) -> Result<Bindings<'a>> {
        let facts = &module.facts;
        let mut bindings = Bindings {
            file,
            module,
            targets: HashMap::new(),
            receivers: &self.receivers,
        };
        let Some(package) = &facts.go.package else {
            return Ok(bindings);
        };
        let mut ambiguities = BTreeMap::new();
        for (i, call) in facts.calls.iter().enumerate() {
            let name = call.callee.as_str();
            if !name.contains('.') && !facts.go.shadowed.contains_key(&i) {
                bindings
                    .targets
                    .entry(name)
                    .or_insert_with(|| self.lookup(file, package, name, &mut ambiguities));
            }
        }
        // Only definite bindings belong in the proof graph. Keep alternatives for the public writer.
        if ambiguities != facts.go.ambiguities {
            tx.prepare_cached(
                "UPDATE files SET facts=json_set(facts,'$.go.ambiguities',json(?)) WHERE path=?",
            )?
            .execute(params![serde_json::to_string(&ambiguities)?, file])?;
        }
        Ok(bindings)
    }
}
