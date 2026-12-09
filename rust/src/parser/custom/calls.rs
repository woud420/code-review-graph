use crate::model::{ParsedFile, syntax::Site};
use crate::parser::syntax::qualified;
use serde_json::json;
use std::collections::HashMap;

pub(super) fn resolve(file: &mut ParsedFile) {
    if file.calls.is_empty() {
        return;
    }
    let names = &file.syntax.custom_names;
    let mut by_base: HashMap<String, Vec<&str>> = HashMap::new();
    let mut by_name = HashMap::new();
    for symbol in &file.symbols {
        let name = &names[&symbol.name];
        let base = qualified(name.parent.as_deref().unwrap_or(""), &name.name);
        by_name.entry(&name.name).or_insert_with(|| base.clone());
        by_base.entry(base).or_default().push(&symbol.name);
    }
    for call in &file.calls {
        let parent = names
            .get(&call.caller)
            .and_then(|name| name.parent.as_deref());
        let scoped = qualified(parent.unwrap_or(""), &call.callee);
        let group = by_base.get_key_value(&scoped).or_else(|| {
            by_name
                .get(&call.callee)
                .and_then(|base| by_base.get_key_value(base))
        });
        let mut extra = json!({});
        let target = group.and_then(|(base, candidates)| match candidates.as_slice() {
            [one] => Some((*one).to_owned()),
            several if several.contains(&call.caller.as_str()) => Some(call.caller.clone()),
            several => {
                extra = json!({
                    "collision_endpoint": base,
                    "ambiguous_targets": &several[..several.len().min(20)],
                    "ambiguous_target_count": several.len(),
                    "ambiguous_targets_truncated": several.len() > 20,
                    "confidence": 0.4,
                    "confidence_tier": "AMBIGUOUS",
                });
                None
            }
        });
        file.syntax.sites.entry(call.line).or_default().push(Site {
            caller: call.caller.clone(),
            raw: call.callee.clone(),
            target,
            extra,
        });
    }
}
