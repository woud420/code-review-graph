use super::{Module, Resolver, Target};
use crate::model::Import;
use std::collections::BTreeMap;

pub(super) fn python_base(from: &str, specifier: &str, root_is_package: bool) -> Option<String> {
    let rest = specifier.trim_start_matches('.');
    let dots = specifier.len() - rest.len();
    let mut parts: Vec<_> = Vec::new();
    if dots > 0 {
        if let Some((package, _)) = from.rsplit_once('/') {
            parts.extend(package.split('/'));
        }
        for _ in 1..dots {
            parts.pop()?;
        }
        if parts.is_empty() && !root_is_package {
            return None;
        }
    } else if rest.is_empty() {
        return None;
    }
    if !rest.is_empty() {
        for part in rest.split('.') {
            if part.is_empty() || !part.chars().all(|c| c == '_' || c.is_alphanumeric()) {
                return None;
            }
            parts.push(part);
        }
    }
    Some(parts.join("/"))
}

pub(super) fn python_file(modules: &BTreeMap<String, Module>, base: &str) -> Option<String> {
    let package = if base.is_empty() {
        "__init__.py".to_owned()
    } else {
        format!("{base}/__init__.py")
    };
    [package, format!("{base}.py")]
        .into_iter()
        .find(|p| modules.contains_key(p))
}

impl Resolver {
    pub(super) fn python_import(
        &self,
        file: &str,
        import: &Import,
        suffix: &str,
        member: String,
    ) -> Option<Target> {
        let base = python_base(
            file,
            &import.module,
            self.modules.contains_key("__init__.py"),
        )?;
        let module = if import.module.starts_with('.') {
            python_file(&self.modules, &base)
        } else {
            crate::model::python_modules::absolute_module(file, &import.module, |p| {
                self.modules.contains_key(p)
            })
        };
        let base = module
            .as_deref()
            .and_then(|p| {
                p.strip_suffix("/__init__.py")
                    .or_else(|| p.strip_suffix(".py"))
            })
            .filter(|_| !import.module.starts_with('.'))
            .map_or(base, str::to_owned);

        // "from pkg import x" can bind pkg.x when x is a submodule. An
        // explicit export from __init__.py wins, except when it is this very import.
        let could_be_submodule = import.imported != "*"
            && !suffix.is_empty()
            && module.as_deref().is_none_or(|path| {
                (path == "__init__.py" || path.ends_with("/__init__.py"))
                    && !self.modules[path].facts.exports.iter().any(|e| {
                        e.name == import.imported
                            && !(path == file && e.local == import.local && e.module.is_none())
                    })
            });
        if could_be_submodule {
            let child = if base.is_empty() {
                import.imported.clone()
            } else {
                format!("{base}/{}", import.imported)
            };
            if let Some(child) = python_file(&self.modules, &child) {
                return Some((child, suffix.to_owned()));
            }
        }
        Some((module?, member))
    }
}
