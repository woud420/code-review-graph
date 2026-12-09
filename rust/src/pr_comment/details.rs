use super::{sections, text::grouped};
use serde_json::Value;

const HEADINGS: [(&str, &str); 7] = [
    ("risk", "Why these risk scores"),
    ("communities", "Communities touched"),
    ("hubs", "Hubs and chokepoints"),
    ("coupling", "Coupling across boundaries"),
    ("impact", "Impact radius"),
    ("gaps", "Untested hotspots"),
    ("graph", "Graph"),
];

pub fn parse(spec: &str) -> Result<Vec<&'static str>, String> {
    let requested: Vec<_> = spec
        .split(',')
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty())
        .collect();
    let unknown: Vec<_> = requested
        .iter()
        .filter(|p| p.as_str() != "all" && !HEADINGS.iter().any(|(k, _)| k == p))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "unknown detail section(s): {}; choose from {}, or all",
            unknown.join(", "),
            HEADINGS.map(|(k, _)| k).join(", ")
        ));
    }
    Ok(HEADINGS
        .iter()
        .map(|(k, _)| *k)
        .filter(|k| requested.iter().any(|p| p == "all" || p == k))
        .collect())
}

pub fn block(data: &Value, requested: &[&str], cap: usize) -> Vec<String> {
    let mut lines = vec![
        "<details>".into(),
        format!("<summary>Graph context: {}</summary>", requested.join(", ")),
        String::new(),
    ];
    let tail = ["".into(), "</details>".into()];
    if !data.is_object() {
        lines.push("_This report has no graph context. It is added by `code-review-graph detect-changes --details ...`; the installed code-review-graph may be older than that option._".into());
        lines.extend(tail);
        return if lines.join("\n").len() <= cap {
            lines
        } else {
            vec![]
        };
    }
    let mut items = Vec::new();
    for &name in requested {
        if !items.is_empty() {
            items.push((name, String::new()));
        }
        let section = &data[name];
        let heading = HEADINGS.iter().find(|(s, _)| *s == name).unwrap().1;
        let body = if section.is_null() {
            vec![
                format!("#### {heading}"),
                String::new(),
                "_This section is not in the report._".into(),
            ]
        } else {
            sections::render(name, heading, section)
        };
        items.extend(body.into_iter().map(|line| (name, line)));
    }
    let head_bytes = lines.join("\n").len();
    let tail_bytes = 2 + "</details>".len();
    let size = items.iter().map(|(_, s)| s.len() + 1).sum::<usize>();
    if head_bytes + size + tail_bytes <= cap {
        lines.extend(items.into_iter().map(|(_, s)| s));
        lines.extend(tail);
        return lines;
    }
    let note = |names: &[&str]| {
        format!(
            "> Graph context cut at {} bytes. Cut short or not shown: {}.",
            grouped(cap as i64),
            names.join(", ")
        )
    };
    let mut room = cap.saturating_sub(head_bytes + tail_bytes + 2 + note(requested).len());
    let mut cutoff = 0;
    for (_, s) in &items {
        if s.len() + 1 > room {
            break;
        }
        lines.push(s.clone());
        room -= s.len() + 1;
        cutoff += 1;
    }
    let missing: Vec<_> = requested
        .iter()
        .filter(|k| items[cutoff..].iter().any(|(s, _)| s == *k))
        .copied()
        .collect();
    while lines.len() > 3
        && lines
            .last()
            .is_some_and(|s| s.is_empty() || s.starts_with("####"))
    {
        lines.pop();
    }
    lines.push(String::new());
    lines.push(note(&missing));
    lines.extend(tail);
    if lines.join("\n").len() <= cap {
        lines
    } else {
        vec![]
    }
}
