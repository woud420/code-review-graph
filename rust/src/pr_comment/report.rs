use super::{details, text::*};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::collections::HashSet;

fn bound(total: usize, max: i64) -> usize {
    if max >= 0 {
        total.min(max as usize)
    } else {
        total.saturating_sub(max.unsigned_abs() as usize)
    }
}

struct Coverage<'a> {
    gaps: &'a [Value],
    names: HashSet<&'a str>,
    indirect: HashSet<&'a str>,
    unreached_total: i64,
    indirect_total: i64,
    total: i64,
}

impl<'a> Coverage<'a> {
    fn read(report: &'a Value) -> Self {
        let gaps = rows(&report["test_gaps"]);
        let names = gaps.iter().map(symbol).collect();
        let indirect: HashSet<_> = gaps
            .iter()
            .filter(|g| g["coverage"] == "indirect")
            .map(symbol)
            .collect();
        let indirect_total = report["test_gaps_indirect"]
            .as_i64()
            .unwrap_or(indirect.len() as i64);
        let unreached_total = report["test_gaps_uncovered"]
            .as_i64()
            .unwrap_or(gaps.len() as i64 - indirect_total);
        let total = report["test_gaps_total"]
            .as_i64()
            .unwrap_or(unreached_total + indirect_total);
        Self {
            gaps,
            names,
            indirect,
            unreached_total,
            indirect_total,
            total,
        }
    }

    fn summary(&self) -> String {
        let mut text = format!("{} test gap(s)", self.total);
        if self.indirect_total != 0 {
            text.push_str(&format!(
                " ({} with no tested caller found, {} reached only through a caller)",
                self.unreached_total, self.indirect_total
            ));
        }
        text
    }
    fn tested(&self, entry: &Value) -> &'static str {
        let id = symbol(entry);
        if truth(&entry["is_test"]) {
            "(test)"
        } else if self.indirect.contains(id) {
            "indirect"
        } else if self.names.contains(id) {
            "no"
        } else if self.total > self.gaps.len() as i64 {
            "?"
        } else {
            "yes"
        }
    }
    fn section(&self, lines: &mut Vec<String>) {
        if self.gaps.is_empty() {
            return;
        }
        let (indirect, unreached): (Vec<_>, Vec<_>) =
            self.gaps.iter().partition(|g| g["coverage"] == "indirect");
        if !unreached.is_empty() || indirect.is_empty() {
            lines.extend(["", "### Test gaps", ""].map(str::to_owned));
            let mut seen = HashSet::new();
            for entry in unreached
                .into_iter()
                .filter(|v| seen.insert(symbol(v)))
                .take(5)
            {
                lines.push(format!(
                    "- {} ({})",
                    escape(relative(symbol(entry)), 120),
                    location(entry)
                ));
            }
            let remaining = self.unreached_total - seen.len() as i64;
            if remaining > 0 {
                lines.push(format!("- ...and {remaining} more with no direct test"));
            }
        }
        if !indirect.is_empty() {
            lines.extend(["","### Reached only through a caller","",
                "No test names these directly, but a tested caller reaches them along the call path shown. That is a path in the call graph, not a record of execution -- the caller's tests may never take this branch. Treat it as where to look, not as coverage: these count as gaps and are scored as untested.",""].map(str::to_owned));
            let mut seen = HashSet::new();
            for entry in indirect
                .into_iter()
                .filter(|v| seen.insert(symbol(v)))
                .take(5)
            {
                let via = name(&entry["covered_via"]);
                let depth = &entry["covered_depth"];
                let hops = if truth(depth) {
                    format!("{} hop(s)", escape(&raw(depth), 120))
                } else {
                    "caller".into()
                };
                lines.push(format!(
                    "- {} ({}) — via {via}, {hops}",
                    escape(relative(symbol(entry)), 120),
                    location(entry)
                ));
            }
            let remaining = self.indirect_total - seen.len() as i64;
            if remaining > 0 {
                lines.push(format!(
                    "- ...and {remaining} more reached only through a caller"
                ));
            }
        } else if self.indirect_total != 0 {
            lines.push(String::new());
            lines.push(format!("_{} more gap(s) are reached only through a caller; the list above was truncated before them._",self.indirect_total));
        }
    }
}

fn changes(
    lines: &mut Vec<String>,
    entries: &[Value],
    max: i64,
    gaps: &Coverage<'_>,
) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    lines.extend(
        [
            "",
            "### Risk-scored changes",
            "",
            "| Risk | Level | Symbol | Location | Tested |",
            "| ---: | :--- | :--- | :--- | :---: |",
        ]
        .map(str::to_owned),
    );
    for entry in &entries[..bound(entries.len(), max)] {
        let n = score(&entry["risk_score"])?;
        lines.push(format!(
            "| {n:.2} | {} | {} | {} | {} |",
            risk(n),
            escape(relative(symbol(entry)), 120),
            location(entry),
            gaps.tested(entry)
        ));
    }
    if entries.len() as i64 > max {
        lines.push(String::new());
        lines.push(format!(
            "...and {} more changed symbol(s).",
            entries.len() as i128 - i128::from(max)
        ));
    }
    Ok(())
}
fn removals(lines: &mut Vec<String>, entries: &[Value], total: i64) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    lines.extend(
        [
            "",
            "### Removed symbols",
            "",
            "| Risk | Level | Symbol | Was at | Still used by |",
            "| ---: | :--- | :--- | :--- | :--- |",
        ]
        .map(str::to_owned),
    );
    for entry in entries.iter().take(10) {
        let mut was = name(&entry["file"]);
        if truth(&entry["old_line_start"]) {
            was.push(':');
            was.push_str(&escape(&raw(&entry["old_line_start"]), 120));
        }
        let users: Vec<_> = rows(&entry["used_by"])
            .iter()
            .map(|u| escape(relative(symbol(u)), 80))
            .collect();
        let total = entry["used_by_total"]
            .as_i64()
            .unwrap_or(users.len() as i64);
        let mut cell = if total == 0 {
            "nothing found".into()
        } else {
            users.join(", ")
        };
        if total > users.len() as i64 {
            cell.push_str(&format!(" +{} more", total - users.len() as i64));
        }
        let n = score(&entry["risk_score"])?;
        lines.push(format!(
            "| {n:.2} | {} | {} | {was} | {cell} |",
            risk(n),
            escape(relative(symbol(entry)), 120)
        ));
    }
    let extra = total - entries.len().min(10) as i64;
    if extra > 0 {
        lines.push(String::new());
        lines.push(format!("...and {extra} more removed symbol(s)."));
    }
    Ok(())
}

fn flows(lines: &mut Vec<String>, entries: &[Value], max: i64) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    lines.extend(["", "### Affected execution flows", ""].map(str::to_owned));
    for entry in &entries[..bound(entries.len(), max)] {
        let critical = if entry["criticality"].is_null() {
            "n/a".into()
        } else {
            format!("{:.2}", score(&entry["criticality"])?)
        };
        let count = |key: &str| {
            entry
                .get(key)
                .map(raw)
                .map(|s| escape(&s, 120))
                .unwrap_or_else(|| "?".into())
        };
        lines.push(format!(
            "- **{}** — criticality {critical}, {} node(s) across {} file(s)",
            escape(or(&entry["name"], "?"), 120),
            count("node_count"),
            count("file_count")
        ));
    }
    if entries.len() as i64 > max {
        lines.push(format!(
            "- ...and {} more affected flow(s)",
            entries.len() as i128 - i128::from(max)
        ));
    }
    Ok(())
}

pub fn render(
    report: &Value,
    max_functions: i64,
    max_flows: i64,
    sections: &[&str],
) -> Result<String> {
    for key in [
        "changed_functions",
        "affected_flows",
        "test_gaps",
        "review_priorities",
        "removed_symbols",
    ] {
        let entries = &report[key];
        ensure!(
            !truth(entries)
                || entries
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_object)),
            "invalid report field {key}: expected a list of objects"
        );
    }
    for removed in rows(&report["removed_symbols"]) {
        let users = &removed["used_by"];
        ensure!(
            !truth(users)
                || users
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_object)),
            "invalid report field used_by: expected a list of objects"
        );
    }
    ensure!(
        !truth(&report["context_savings"]) || report["context_savings"].is_object(),
        "invalid report field context_savings: expected an object"
    );
    let n = score(&report["risk_score"])?;
    let changed = rows(&report["changed_functions"]);
    let affected = rows(&report["affected_flows"]);
    let removed = rows(&report["removed_symbols"]);
    let total = report["removed_symbols_total"]
        .as_i64()
        .unwrap_or(removed.len() as i64);
    let coverage = Coverage::read(report);
    let mut lines = base();
    let removed_text = if total != 0 {
        format!("{total} removed, ")
    } else {
        String::new()
    };
    lines.push(format!("**Overall risk: {n:.2} ({})** — {} changed function(s)/class(es), {removed_text}{} affected flow(s), {}",risk(n).to_uppercase(),changed.len(),affected.len(),coverage.summary()));
    let priority = rows(&report["review_priorities"]);
    changes(
        &mut lines,
        if priority.is_empty() {
            changed
        } else {
            priority
        },
        max_functions,
        &coverage,
    )?;
    removals(&mut lines, removed, total)?;
    flows(&mut lines, affected, max_flows)?;
    coverage.section(&mut lines);
    let saved = &report["context_savings"];
    if truth(&saved["saved_tokens"]) && !saved["saved_percent"].is_null() {
        lines.push(String::new());
        let delta = score(&saved["saved_tokens"])? as i64;
        let direction = if delta < 0 { "more" } else { "fewer" };
        let percent = (score(&saved["saved_percent"])? as i64).unsigned_abs();
        lines.push(format!("**Token savings:** this graph-backed report used ~{} {direction} tokens (~{percent}%) than reading every changed file in full (estimated, chars/4 approximation).",
            grouped(delta.saturating_abs())));
    }
    if truth(&report["functions_truncated"]) {
        lines.push(String::new());
        lines.push("> Note: analysis was capped at the configured maximum number of changed functions (set `CRG_MAX_CHANGED_FUNCS` to adjust).".into());
    }
    if !sections.is_empty() {
        let base_len = lines.iter().map(String::len).sum::<usize>()
            + lines.len().saturating_sub(1)
            + "\n\n---\n\n".len()
            + FOOTER.len();
        let room = BODY_LIMIT.saturating_sub(base_len + 2).min(12000);
        let block = details::block(&report["details"], sections, room);
        if !block.is_empty() {
            lines.push(String::new());
            lines.extend(block);
        }
    }
    Ok(finish(lines))
}
