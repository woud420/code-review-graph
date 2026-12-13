use super::*;

pub(super) fn tokens(v: &Value) -> usize {
    let raw = v.to_string();
    if raw.is_ascii() {
        return raw.len().div_ceil(4);
    }
    raw.chars()
        .map(|c| if c.is_ascii() { 1 } else { 6 * c.len_utf16() })
        .sum::<usize>()
        .div_ceil(4)
}

pub(super) fn difference(baseline: usize, returned: usize) -> (i64, i64) {
    let saved = baseline as i64 - returned as i64;
    let percent = if baseline == 0 {
        0
    } else {
        (100. * saved as f64 / baseline as f64).round_ties_even() as i64
    };
    (saved, percent)
}

pub(super) fn attach(
    out: &mut Value,
    conn: &Connection,
    tool: &str,
    detail: &str,
    scope: Option<(usize, i64)>,
    baseline: usize,
) {
    if baseline == 0 {
        return;
    }
    let returned = tokens(out);
    let (saved, percent) = difference(baseline, returned);
    history::record(conn, tool, detail, scope, baseline, returned);
    out["context_savings"] = json!({
        "estimated": true,
        "saved_tokens": saved,
        "saved_percent": percent,
    });
}
