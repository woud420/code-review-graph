use super::{Resolver, Target};
use std::collections::HashSet;

impl Resolver {
    pub(super) fn python_order(&self, class: &Target) -> Option<&[Target]> {
        self.linearize(class, &mut HashSet::new())
    }

    fn linearize(&self, class: &Target, active: &mut HashSet<Target>) -> Option<&[Target]> {
        let (path, name) = class;
        let cache = self.python.get(path)?.orders.get(name)?;
        // A source hierarchy can be incomplete, cyclic or arbitrarily deep.
        if active.len() >= 128 || active.contains(class) {
            return None;
        }
        cache
            .get_or_init(|| {
                active.insert(class.clone());
                let result = self.merge_bases(class, active);
                active.remove(class);
                result
            })
            .as_deref()
    }

    fn merge_bases(&self, class: &Target, active: &mut HashSet<Target>) -> Option<Vec<Target>> {
        let (path, name) = class;
        let facts = &self.modules[path].facts.python;
        let definition = facts.definitions.get(name)?;
        if definition.dynamic_base {
            return None;
        }
        let mut order = vec![class.clone()];
        if definition.bases.is_empty() {
            return Some(order);
        }
        let parents = definition
            .bases
            .iter()
            .filter(|base| *base != "object" || facts.definitions.contains_key("object"))
            .map(|base| self.resolve_binding(path, base, 0))
            .collect::<Option<Vec<_>>>()?;
        let mut sequences = parents
            .iter()
            .map(|parent| self.linearize(parent, active))
            .collect::<Option<Vec<_>>>()?;
        sequences.push(&parents);
        // C3 admits a head only when no parent order still requires it later.
        while sequences.iter().any(|s| !s.is_empty()) {
            let head = sequences
                .iter()
                .filter_map(|s| s.first())
                .find(|candidate| {
                    sequences
                        .iter()
                        .all(|seq| seq.len() < 2 || !seq[1..].contains(candidate))
                })?;
            order.push(head.clone());
            for seq in &mut sequences {
                if seq.first() == Some(head) {
                    *seq = &seq[1..];
                }
            }
        }
        Some(order)
    }
}
