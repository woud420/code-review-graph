use super::{JS_EXTENSIONS, Resolver, Target};
use crate::model::{Call, Import};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Binding {
    Local,
    Imported,
    Exported,
}

pub(super) fn head(name: &str) -> &str {
    name.split_once('.').map_or(name, |(head, _)| head)
}

fn member_name(binding: &str, suffix: &str) -> Option<String> {
    match (binding, suffix) {
        ("*", "") => None,
        ("*", member) => Some(member.to_owned()),
        (name, "") => Some(name.to_owned()),
        (name, member) => Some(format!("{name}.{member}")),
    }
}

fn import_suffix<'a>(name: &'a str, local: &str) -> Option<&'a str> {
    if local.is_empty() {
        return None;
    }
    let rest = name.strip_prefix(local)?;
    if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix('.')
    }
}

impl Resolver {
    fn imported_target(&self, file: &str, import: &Import, suffix: &str) -> Option<Target> {
        let member = member_name(&import.imported, suffix)?;
        if crate::parser::has_extension(file, "py") {
            self.python_import(file, import, suffix, member)
        } else {
            Some((self.module_path(file, &import.module)?, member))
        }
    }

    fn module_path(&self, from: &str, specifier: &str) -> Option<String> {
        if !specifier.starts_with("./") && !specifier.starts_with("../") {
            return self
                .ts_paths
                .resolve(from, specifier, |p| self.modules.contains_key(p));
        }
        let mut base = PathBuf::from(from).parent()?.to_owned();
        for component in Path::new(specifier).components() {
            match component {
                Component::CurDir => {}
                Component::Normal(part) => base.push(part),
                Component::ParentDir if base.pop() => {}
                _ => return None,
            }
        }
        let base = base.to_str()?.replace(std::path::MAIN_SEPARATOR, "/");
        let mut candidates = vec![base.clone()];
        let replacements: &[&str] = match Path::new(&base).extension().and_then(|p| p.to_str()) {
            Some("js") => &["ts", "tsx", "jsx"],
            Some("mjs") => &["mts"],
            Some("cjs") => &["cts"],
            Some("jsx") => &["tsx"],
            _ => &[],
        };
        for ext in replacements {
            candidates.push(
                Path::new(&base)
                    .with_extension(ext)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        for ext in JS_EXTENSIONS {
            candidates.push(format!("{base}.{ext}"));
        }
        for ext in JS_EXTENSIONS {
            candidates.push(format!("{base}/index.{ext}"));
        }
        candidates
            .into_iter()
            .find(|p| self.modules.contains_key(p))
    }

    pub(super) fn resolve_binding(&self, origin: &str, name: &str, line: usize) -> Option<Target> {
        let module = &self.modules[origin];
        if let Some(count) = module.symbol_counts.get(name) {
            return (*count == 1).then(|| (origin.to_owned(), name.to_owned()));
        }
        // A matching import must share the first component, including scoped aliases.
        if !module.import_heads.contains(head(name)) {
            return None;
        }
        self.resolve_from(Binding::Local, origin, name, line)
    }

    fn resolve_from(
        &self,
        start: Binding,
        origin: &str,
        name: &str,
        line: usize,
    ) -> Option<Target> {
        // A barrel can both traverse a cycle and reach the same declaration by
        // different routes. Track lookup states and compare terminal identities.
        let mut pending = vec![(start, origin.to_owned(), name.to_owned())];
        let mut seen = HashSet::new();
        let mut resolved = None;
        while let Some(state) = pending.pop() {
            if !seen.insert(state.clone()) {
                continue;
            }
            let (binding, file, name) = state;
            let module = &self.modules[&file];
            let (head, tail) = name.split_once('.').unwrap_or((&name, ""));
            match binding {
                Binding::Local | Binding::Imported => {
                    if binding == Binding::Local
                        && let Some(count) = module.symbol_counts.get(&name)
                    {
                        let target = (file, name);
                        if *count != 1 || resolved.as_ref().is_some_and(|other| other != &target) {
                            return None;
                        }
                        resolved = Some(target);
                        continue;
                    }
                    let local = module
                        .facts
                        .python
                        .scoped_imports
                        .iter()
                        .filter(|i| {
                            file == origin
                                && i.start <= line
                                && line <= i.end
                                && import_suffix(&name, &i.binding.local).is_some()
                        })
                        .min_by_key(|i| i.end - i.start);
                    let imports = if let Some(scoped) = local {
                        std::slice::from_ref(&scoped.binding)
                    } else {
                        &module.facts.imports[..]
                    };
                    let longest = imports
                        .iter()
                        .filter(|i| import_suffix(&name, &i.local).is_some())
                        .map(|i| i.local.len())
                        .max();
                    for import in imports.iter().filter(|i| Some(i.local.len()) == longest) {
                        if let Some(suffix) = import_suffix(&name, &import.local)
                            && let Some((other, target)) =
                                self.imported_target(&file, import, suffix)
                        {
                            pending.push((Binding::Exported, other, target));
                        }
                    }
                }
                Binding::Exported => {
                    let explicit = module.facts.exports.iter().any(|e| e.name == head);
                    for export in &module.facts.exports {
                        let target = if explicit && export.name == head {
                            let Some(target) = member_name(&export.local, tail) else {
                                continue;
                            };
                            target
                        } else if !explicit && export.name == "*" && head != "default" {
                            name.clone()
                        } else {
                            continue;
                        };
                        match &export.module {
                            Some(specifier) => {
                                if let Some(other) = self.module_path(&file, specifier) {
                                    pending.push((Binding::Exported, other, target));
                                }
                            }
                            None => pending.push((Binding::Local, file.clone(), target)),
                        }
                    }
                }
            }
        }
        resolved
    }

    pub(super) fn resolve_constructor(
        &self,
        file: &str,
        index: usize,
        call: &Call,
        specifier: &str,
        snapshot: &mut Option<blake3::Hasher>,
    ) -> anyhow::Result<Option<Target>> {
        let target = self.resolve_from(Binding::Imported, file, &call.callee, call.line);
        // Even an unresolved class can gain or lose the import edge to its module.
        let fallback = if target.is_none() {
            self.module_path(file, specifier)
        } else {
            None
        };
        let hash = snapshot.get_or_insert_with(blake3::Hasher::new);
        serde_json::to_writer(hash, &(index, &target, fallback))?;
        Ok(target)
    }
}
