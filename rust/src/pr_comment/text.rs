use anyhow::{Result, bail};
use serde_json::Value;
use std::env;

pub const MARKER: &str = "<!-- code-review-graph-report -->";
pub const FOOTER: &str = "*Powered by [code-review-graph](https://github.com/tirth8205/code-review-graph) — local-first analysis; no code leaves the CI runner.*";
pub const BODY_LIMIT: usize = 59_999; // The artifact also contains one final newline.

pub fn raw(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

pub fn truth(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::String(s) => !s.is_empty(),
    }
}

pub fn or<'a>(v: &'a Value, fallback: &'a str) -> &'a str {
    v.as_str().filter(|s| !s.is_empty()).unwrap_or(fallback)
}
pub fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn score(v: &Value) -> Result<f64> {
    if !truth(v) {
        return Ok(0.);
    }
    if v == true {
        return Ok(1.);
    }
    let n = v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
    match n {
        Some(n) if n.is_finite() => Ok(n),
        _ => bail!("invalid numeric risk or criticality value: {v}"),
    }
}
pub fn risk(n: f64) -> &'static str {
    if n >= 0.85 {
        "critical"
    } else if n >= 0.7 {
        "high"
    } else if n >= 0.4 {
        "medium"
    } else {
        "low"
    }
}

pub fn relative(s: &str) -> &str {
    let (path, _) = s.split_once("::").unwrap_or((s, ""));
    if path.starts_with('/') {
        if let Ok(root) = env::var("GITHUB_WORKSPACE") {
            let root = root.trim();
            let prefix = format!("{}/", root.trim_end_matches('/'));
            if !root.is_empty() && path.starts_with(&prefix) {
                return &s[prefix.len()..];
            }
        }
        if let Ok(repo) = env::var("GITHUB_REPOSITORY")
            && let Some((_, name)) = repo.rsplit_once('/')
            && !name.is_empty()
        {
            let marker = format!("/{name}/{name}/");
            if let Some(i) = path.find(&marker) {
                return &s[i + marker.len()..];
            }
        }
    }
    s
}

pub fn escape(s: &str, limit: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\r' | '\n' => out.push(' '),
            '\t' => out.push(c),
            c if c.is_ascii_control() => (),
            '\\' | '|' | '`' | '*' | '_' | '[' | ']' | '<' | '>' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    if out.chars().count() > limit {
        let cutoff = out.char_indices().nth(limit.saturating_sub(3)).unwrap().0;
        out.truncate(cutoff);
        out.push_str("...");
    }
    out
}
pub fn name(v: &Value) -> String {
    escape(relative(or(v, "?")), 120)
}
pub fn symbol(entry: &Value) -> &str {
    or(&entry["qualified_name"], or(&entry["name"], "?"))
}
pub fn location(v: &Value) -> String {
    let mut file = escape(relative(or(&v["file_path"], or(&v["file"], "?"))), 120);
    if truth(&v["line_start"]) {
        file.push(':');
        file.push_str(&escape(&raw(&v["line_start"]), 120));
    }
    file
}
pub fn grouped(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = if n < 0 { "-".to_owned() } else { String::new() };
    for (i, b) in digits.bytes().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(char::from(b));
    }
    out
}
pub fn num(v: &Value) -> String {
    v.as_i64().map(grouped).unwrap_or_else(|| "?".into())
}
pub fn base() -> Vec<String> {
    [MARKER, "", "## code-review-graph review", ""]
        .map(str::to_owned)
        .into()
}
pub fn finish(mut lines: Vec<String>) -> String {
    lines.extend(["", "---", "", FOOTER].map(str::to_owned));
    let mut body = lines.join("\n");
    if body.len() > BODY_LIMIT {
        let suffix = format!("\n\n*Report truncated.*\n\n{FOOTER}");
        let cut = body.floor_char_boundary(BODY_LIMIT - suffix.len());
        let row = body[..cut].rfind('\n').filter(|i| *i > 0).unwrap_or(cut);
        body.truncate(row);
        body.push_str(&suffix);
    }
    body
}
