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

fn estimate(baseline: usize, returned: usize) -> (i64, i64) {
    let saved = baseline as i64 - returned as i64;
    let percent = if baseline == 0 {
        0
    } else {
        // Match the estimator's division before scaling, including half-percent ties.
        (saved as f64 / baseline as f64 * 100.).round_ties_even() as i64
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
    let (saved, percent) = estimate(baseline, returned);
    history::record(conn, tool, detail, scope, baseline, returned);
    out["context_savings"] = json!({
        "estimated": true,
        "saved_tokens": saved,
        "saved_percent": percent,
    });
}

#[cfg(test)]
mod tests {
    use super::estimate;

    #[test]
    fn signed_estimates_follow_reference_rounding() {
        assert_eq!(estimate(200, 309), (-109, -55));
        assert_eq!(estimate(200, 91), (109, 55));
        assert_eq!(estimate(200, 201), (-1, 0));
    }
}
