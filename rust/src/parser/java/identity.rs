use crate::model::{ParsedFile, Symbol, syntax::Definition};
use std::collections::{HashMap, HashSet};

pub(crate) struct Previous {
    pub id: String,
    pub line: usize,
    pub kind: String,
    pub params: Option<String>,
    pub modifiers: Option<String>,
}

impl Previous {
    pub(crate) fn from_symbol(symbol: &Symbol, declaration: &Definition) -> Self {
        Self {
            id: symbol.name.clone(),
            line: symbol.start_line,
            kind: symbol.kind.clone(),
            params: declaration.params.clone(),
            modifiers: (!declaration.decorators.is_empty())
                .then(|| declaration.decorators.join(",")),
        }
    }

    fn matches(&self, other: &Self) -> bool {
        self.kind == other.kind && self.params == other.params && self.modifiers == other.modifiers
    }
}

pub(super) fn suffix(
    base: &str,
    kind: &str,
    params: Option<&str>,
    modifiers: Option<&str>,
    taken: impl Fn(&str) -> bool,
) -> String {
    let (parent, name) = base
        .rsplit_once('.')
        .map_or((None, base), |(p, n)| (Some(p), n));
    super::super::syntax::collision_id(
        base.into(),
        (
            kind,
            name,
            parent,
            "java",
            params,
            None::<&str>,
            modifiers,
            kind == "Test",
        ),
        taken,
    )
}

fn plan(base: &str, old: &[Previous], current: &[Previous]) -> Vec<String> {
    let mut reserved: HashSet<String> = old.iter().map(|method| method.id.clone()).collect();
    let mut available: Vec<_> = old.iter().collect();
    let mut ids = vec![None; current.len()];
    for (id, method) in ids.iter_mut().zip(current) {
        if let Some(index) = available.iter().position(|prior| prior.matches(method)) {
            *id = Some(available.remove(index).id.clone());
        }
    }
    // With equal numbers left, the unmatched signatures were edited in place.
    if ids.iter().filter(|id| id.is_none()).count() == available.len() {
        for (id, method) in ids.iter_mut().filter(|id| id.is_none()).zip(available) {
            *id = Some(method.id.clone());
        }
    } else {
        for (id, method) in ids.iter_mut().zip(current) {
            if id.is_some() {
                continue;
            }
            let mut same_line = available
                .iter()
                .enumerate()
                .filter(|(_, m)| m.line == method.line);
            if let Some((index, _)) = same_line.next()
                && same_line.next().is_none()
            {
                *id = Some(available.remove(index).id.clone());
            }
        }
    }
    ids.into_iter()
        .zip(current)
        .map(|(id, method)| {
            id.unwrap_or_else(|| {
                if reserved.insert(base.to_owned()) {
                    return base.to_owned();
                }
                let id = suffix(
                    base,
                    &method.kind,
                    method.params.as_deref(),
                    method.modifiers.as_deref(),
                    |id| reserved.contains(id),
                );
                reserved.insert(id.clone());
                id
            })
        })
        .collect()
}

fn renames(file: &ParsedFile, previous: Vec<Previous>) -> HashMap<String, String> {
    let mut groups: HashMap<String, (Vec<Previous>, Vec<Previous>)> = HashMap::new();
    for id in previous
        .iter()
        .map(|m| &m.id)
        .chain(file.syntax.declarations.keys())
    {
        if let Some((base, _)) = id.split_once(":S") {
            groups.entry(base.to_owned()).or_default();
        }
    }
    let mut changed = HashMap::new();
    if groups.is_empty() {
        return changed;
    }
    for method in previous {
        if let Some((old, _)) = groups.get_mut(base_name(&method.id)) {
            old.push(method);
        }
    }
    for symbol in &file.symbols {
        if let Some((_, current)) = groups.get_mut(base_name(&symbol.name))
            && let Some(declaration) = file.syntax.declarations.get(&symbol.name)
        {
            current.push(Previous::from_symbol(symbol, declaration));
        }
    }
    for (base, (old, current)) in groups {
        let ids = plan(&base, &old, &current);
        for (method, id) in current.into_iter().zip(ids) {
            if method.id != id {
                changed.insert(method.id, id);
            }
        }
    }
    changed
}

pub(super) fn base_name(id: &str) -> &str {
    id.split_once(":S").map_or(id, |(base, _)| base)
}

pub(super) fn reconcile(
    file: &mut ParsedFile,
    previous: Vec<Previous>,
) -> HashMap<String, Vec<String>> {
    if !previous.is_empty() {
        let changes = renames(file, previous);
        if !changes.is_empty() {
            // Rename simultaneously: the old and new base may trade places.
            let declarations = &mut file.syntax.declarations;
            let renamed = changes
                .iter()
                .filter_map(|(from, to)| {
                    declarations
                        .remove(from)
                        .map(|definition| (to.clone(), definition))
                })
                .collect::<Vec<_>>();
            declarations.extend(renamed);
            let owners = file.syntax.edges.iter_mut().map(|edge| &mut edge.owner);
            for id in file.symbols.iter_mut().map(|s| &mut s.name).chain(owners) {
                if let Some(new) = changes.get(id) {
                    id.clone_from(new);
                }
            }
        }
    }
    let mut overloads: HashMap<String, Vec<String>> = HashMap::new();
    for id in file.syntax.declarations.keys() {
        if let Some((base, _)) = id.split_once(":S") {
            overloads
                .entry(base.to_owned())
                .or_insert_with(|| {
                    file.syntax
                        .declarations
                        .contains_key(base)
                        .then(|| base.to_owned())
                        .into_iter()
                        .collect()
                })
                .push(id.clone());
        }
    }
    overloads
}
