use super::{Module, Target};
use crate::model::go::{Origin, Package, Selector};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

type Namespace<'a> = (&'a Path, &'a str);
type Member<'a> = (Namespace<'a>, &'a str);

#[derive(Default)]
pub(super) struct Receivers<'a> {
    local: HashMap<&'a str, Namespace<'a>>,
    imports: HashMap<(&'a str, &'a str), Option<Namespace<'a>>>,
    members: HashMap<Member<'a>, Option<(&'a str, Option<&'a str>)>>,
}

impl<'a> Receivers<'a> {
    pub(super) fn collect(root: &Path, modules: &'a BTreeMap<String, Module>) -> Self {
        let mut index = Self::default();
        let mut folders = HashMap::new();
        for (file, module) in modules {
            let go = &module.facts.go;
            let Some(package) = &go.package else { continue };
            let Some(dir) = Path::new(file).parent() else {
                continue;
            };
            let namespace = (dir, package.name.as_str());
            index.local.insert(file, namespace);
            if file.ends_with("_test.go") || package.constrained {
                continue;
            }
            folders
                .entry(dir)
                .and_modify(|old| {
                    if *old != Some(namespace) {
                        *old = None;
                    }
                })
                .or_insert(Some(namespace));
            for (name, definition) in &go.declarations {
                if !name.contains('.') && !package.functions.get(name).copied().unwrap_or(false) {
                    continue;
                }
                let member = (module.symbol_counts.get(name) == Some(&1))
                    .then_some((file.as_str(), definition.result.as_deref()));
                index
                    .members
                    .entry((namespace, name))
                    .and_modify(|entry| *entry = None)
                    .or_insert(member);
            }
        }
        for &file in index.local.keys() {
            let go = &modules[file].facts.go;
            for (_, import) in &go.imports {
                let Some(dir) = crate::parser::go::local_dir(root, file, import, |path| {
                    folders.contains_key(path)
                }) else {
                    continue;
                };
                let Some(Some(ns)) = folders.get(dir.as_path()) else {
                    continue;
                };
                let alias = go
                    .package
                    .as_ref()
                    .and_then(|p| p.aliases.get(import))
                    .map_or(ns.1, String::as_str);
                if !matches!(alias, "." | "_") {
                    index
                        .imports
                        .entry((file, alias))
                        .and_modify(|entry| *entry = None)
                        .or_insert(Some(*ns));
                }
            }
        }
        index
    }

    fn identity<'s>(&self, file: &str, name: &'s str) -> Option<(Namespace<'a>, &'s str)> {
        if let Some((module, ty)) = name.split_once('.') {
            if !ty.starts_with(char::is_uppercase) {
                return None;
            }
            Some(((*self.imports.get(&(file, module))?)?, ty))
        } else {
            Some((*self.local.get(file)?, name))
        }
    }

    pub(super) fn resolve(
        &self,
        file: &str,
        package: &Package,
        selector: &Selector,
    ) -> Option<Target> {
        if package.constrained {
            return None;
        }
        let (ns, ty) = match selector.origin.as_ref()? {
            Origin::Typed(ty) => self.identity(file, ty)?,
            Origin::Returned(factory) => {
                let key = self.identity(file, factory)?;
                let (owner, ty) = (*self.members.get(&key)?)?;
                self.identity(owner, ty?)?
            }
        };
        let method = selector.raw.rsplit_once('.')?.1;
        if Some(&ns) != self.local.get(file) && !method.starts_with(char::is_uppercase) {
            return None;
        }
        let name = format!("{ty}.{method}");
        let (target, _) = (*self.members.get(&(ns, &name))?)?;
        Some((target.to_owned(), name))
    }
}
