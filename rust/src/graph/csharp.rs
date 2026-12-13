use super::{Resolver, Target};
use crate::model::syntax::Site;
use serde_json::Value;
use std::collections::BTreeSet;

fn unique(hits: &[Target]) -> Option<Target> {
    match hits {
        [only] => Some(only.clone()),
        _ => None,
    }
}

impl Resolver {
    fn usings<'a>(
        &'a self,
        file: &str,
        metadata: &'a Value,
    ) -> impl Iterator<Item = &'a crate::model::syntax::Edge> {
        self.csharp
            .imports
            .get(file)
            .into_iter()
            .flatten()
            .chain(
                self.csharp
                    .projects
                    .get(file)
                    .and_then(|p| self.csharp.global_imports.get(p))
                    .into_iter()
                    .flatten(),
            )
            .filter(|edge| {
                metadata["csharp_scopes"]
                    .as_array()
                    .is_some_and(|scopes| scopes.contains(&edge.extra["csharp_scopes"][0]))
            })
    }

    pub(super) fn csharp_type(
        &self,
        file: &str,
        owner: &str,
        ty: &str,
        metadata: &Value,
    ) -> Option<Target> {
        let types = &self.csharp.types;
        if let Some(global) = ty.strip_prefix("global.") {
            return unique(types.get(global)?);
        }
        let mut parent = owner;
        while let Some((scope, _)) = parent.rsplit_once('.') {
            if let Some(hits) = types.get(&format!("{scope}.{ty}")) {
                return unique(hits);
            }
            parent = scope;
        }
        let mut found = BTreeSet::new();
        for edge in self.usings(file, metadata) {
            let suffix = if edge.extra["csharp_using_kind"] == "alias" {
                let (alias, rest) = ty.split_once('.').unwrap_or((ty, ""));
                if edge.extra["csharp_alias"] != alias {
                    continue;
                }
                rest
            } else {
                ty
            };
            let name = if suffix.is_empty() {
                edge.target.clone()
            } else {
                format!("{}.{suffix}", edge.target)
            };
            if let Some(hits) = types.get(&name) {
                found.extend(hits);
            }
        }
        if !found.is_empty() {
            return (found.len() == 1).then(|| (*found.pop_first().unwrap()).clone());
        }
        unique(types.get(ty)?)
    }

    pub(super) fn csharp_call(&self, file: &str, site: &Site) -> Option<Target> {
        let project = self.csharp.projects.get(file)?;
        let metadata = &site.extra;
        let raw = metadata["csharp_raw_target"].as_str()?;
        let enclosing = metadata["csharp_containing_type"].as_str().unwrap_or("");
        if metadata["csharp_call_kind"] == "constructor" {
            return self.csharp_type(
                file,
                &site.caller,
                metadata["receiver_scope"].as_str()?,
                metadata,
            );
        }
        let mut candidates = Vec::new();
        if let Some((ty, method)) = raw.split_once("::") {
            if metadata["receiver_resolution"] == "typed_receiver" {
                let (declaring_file, class) = self.csharp_type(file, &site.caller, ty, metadata)?;
                let methods = self.csharp.methods.get(&format!("{class}.{method}"))?;
                let target = unique(methods)?;
                return (target.0 == declaring_file).then_some(target);
            }
            let ty = if ty == "this" { enclosing } else { ty };
            if ty == enclosing {
                candidates.push(vec![format!("{ty}.{method}")]);
            }
            if ty.contains('.') {
                candidates.push(vec![format!("{ty}.{method}")]);
            }
            for scope in metadata["csharp_scopes"].as_array()? {
                let ns = scope[0].as_str()?;
                if !ns.is_empty() {
                    for ns in std::iter::successors(Some(ns), |s| s.rsplit_once('.').map(|p| p.0)) {
                        candidates.push(vec![format!("{ns}.{ty}.{method}")]);
                    }
                }
            }
            let mut imported = Vec::new();
            for edge in self.usings(file, metadata) {
                if edge.extra["csharp_using_kind"] == "alias" {
                    if edge.extra["csharp_alias"] == ty {
                        imported.push(format!("{}.{method}", edge.target));
                    }
                } else {
                    imported.push(format!("{}.{ty}.{method}", edge.target));
                }
            }
            candidates.push(imported);
            candidates.push(vec![format!("{ty}.{method}")]);
        } else if metadata["csharp_call_kind"] == "unqualified" && !enclosing.is_empty() {
            candidates.push(vec![format!("{enclosing}.{raw}")]);
        } else {
            return None;
        }
        let own_member =
            metadata["csharp_call_kind"] == "unqualified" || metadata["receiver"] == "this";
        for names in candidates {
            let hits: BTreeSet<_> = names
                .into_iter()
                .filter_map(|name| self.csharp.methods.get(&name))
                .flatten()
                .filter(|(target_file, _)| {
                    !own_member || self.csharp.projects.get(target_file) == Some(project)
                })
                .cloned()
                .collect();
            if !hits.is_empty() {
                return (hits.len() == 1).then(|| hits.into_iter().next().unwrap());
            }
        }
        None
    }
}
