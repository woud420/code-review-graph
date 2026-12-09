use super::text::*;
use serde_json::Value;

fn list(v: &Value) -> Vec<&Value> {
    rows(v).iter().filter(|v| v.is_object()).collect()
}
fn more(lines: &mut Vec<String>, total: &Value, count: usize, what: &str) {
    let extra = total.as_i64().unwrap_or(count as i64).max(count as i64) - count.min(5) as i64;
    if extra > 0 {
        lines.push(format!("- ...and {} more {what}", grouped(extra)));
    }
}
fn communities(n: i64) -> String {
    format!(
        "{} other {}",
        grouped(n),
        if n == 1 { "community" } else { "communities" }
    )
}
fn signal(k: &str, n: i64) -> String {
    match k {
        "flows" => format!("in {n} flow(s)"),
        "cross_community" => format!("{n} caller(s) from other communities"),
        "tests" if n == 0 => "no tests".into(),
        "tests" if n < 5 => format!("only {n} test(s)"),
        "tests" => format!("{n} tests"),
        "security" => "security-related name".into(),
        "callers" => format!("called from {n} place(s)"),
        "churn" => format!("{n} recent commit(s) to its file"),
        other => format!("{} ({n})", escape(other, 40)),
    }
}
fn risks(lines: &mut Vec<String>, data: &Value) {
    lines.extend(
        [
            "The riskiest changed symbols. Each score is the sum of these signals, largest first.",
            "",
        ]
        .map(str::to_owned),
    );
    let rows = list(data);
    if rows.is_empty() {
        lines.push("_No changed symbol to explain._".into());
        return;
    }
    let order = [
        "flows",
        "cross_community",
        "tests",
        "security",
        "callers",
        "churn",
    ];
    for entry in rows.into_iter().take(5) {
        let mut parts = vec![];
        let mut total = 0.;
        if let Some(signals) = entry["signals"].as_object() {
            for (key, v) in signals {
                if !v.is_object() {
                    continue;
                }
                let (Ok(s), Ok(n)) = (score(&v["score"]), score(&v["count"])) else {
                    continue;
                };
                total += s;
                if s > 0. {
                    parts.push((
                        s,
                        order.iter().position(|k| k == key).unwrap_or(order.len()),
                        format!("{} +{s:.2}", signal(key, n as i64)),
                    ));
                }
            }
        }
        parts.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let cap = if total > 1. + 1e-9 {
            format!(" (the signals add up to {total:.2}, capped at 1.00)")
        } else {
            String::new()
        };
        let reasons = if parts.is_empty() {
            "no signal".into()
        } else {
            parts
                .into_iter()
                .map(|p| p.2)
                .collect::<Vec<_>>()
                .join(", ")
        };
        lines.push(format!(
            "- **{}** ({:.2}): {reasons}{cap}",
            name(&entry["qualified_name"]),
            score(&entry["risk_score"]).unwrap_or(0.)
        ));
    }
}
fn community(lines: &mut Vec<String>, data: &Value) {
    lines.push(format!(
        "The change touches {} of {} communities.",
        num(&data["touched_total"]),
        num(&data["in_graph"])
    ));
    lines.push(String::new());
    let rows = list(&data["touched"]);
    for e in rows.iter().take(5) {
        lines.push(format!(
            "- **{}** ({} symbol(s)): {} changed",
            escape(or(&e["name"], "?"), 120),
            num(&e["size"]),
            num(&e["changed"])
        ));
    }
    more(lines, &data["touched_total"], rows.len(), "communities");
    if let Some(n) = data["unassigned"].as_i64().filter(|n| *n > 0) {
        lines.push(String::new());
        lines.push(format!(
            "_{} changed symbol(s) belong to no community._",
            grouped(n)
        ));
    }
}
fn hubs(lines: &mut Vec<String>, data: &Value) {
    lines.push(format!("Changed code by connections (edges in and out), ranked against all {} connected symbols in the graph. Tests are left out.",num(&data["ranked"])));
    lines.push(String::new());
    let rows = list(&data["nodes"]);
    if rows.is_empty() {
        lines.push("_No changed symbol has a connection._".into());
        return;
    }
    for e in rows.iter().take(5) {
        let mut s = format!(
            "- **{}** ({}): {} connections, rank #{}",
            name(&e["qualified_name"]),
            location(e),
            num(&e["degree"]),
            num(&e["rank"])
        );
        if let Some(n) = e["communities_linked"].as_i64().filter(|n| *n > 0) {
            s.push_str(&format!(", callers and callees in {}", communities(n)));
        }
        lines.push(s);
    }
    more(lines, &data["total"], rows.len(), "symbol(s)");
}
fn coupling(lines: &mut Vec<String>, data: &Value) {
    lines.push(format!("{} link(s) from or to the changed symbols cross a community boundary and {} cross a language boundary. Links to or from tests are left out.",num(&data["cross_community"]),num(&data["cross_language"])));
    lines.push(String::new());
    let entries = list(&data["edges"]);
    for e in entries.iter().take(5) {
        let reasons: Vec<_> = rows(&e["reasons"])
            .iter()
            .filter_map(|r| {
                let (suffix, n) = match r.as_str()? {
                    "cross-language" => ("language", 40),
                    "cross-community" => ("community", 60),
                    _ => return None,
                };
                let source = escape(or(&e[format!("source_{suffix}")], "?"), n);
                let target = escape(or(&e[format!("target_{suffix}")], "?"), n);
                Some(format!("cross-{suffix} ({source} → {target})"))
            })
            .collect();
        lines.push(format!(
            "- {} → {} ({}): {}",
            name(&e["source"]),
            name(&e["target"]),
            escape(or(&e["kind"], "?"), 40),
            if reasons.is_empty() {
                "?".into()
            } else {
                reasons.join(", ")
            }
        ));
    }
    more(lines, &data["total"], entries.len(), "link(s)");
}
fn impact(lines: &mut Vec<String>, data: &Value) {
    lines.push(format!(
        "{}{} symbol(s) in {} file(s) depend on or test the changed files, within {} hop(s).",
        if truth(&data["truncated"]) {
            "At least "
        } else {
            ""
        },
        num(&data["impacted_nodes"]),
        num(&data["impacted_files"]),
        num(&data["depth"])
    ));
    let files = list(&data["top_files"]);
    if !files.is_empty() {
        lines.extend(["", "Most affected files:", ""].map(str::to_owned));
        for e in files.iter().take(5) {
            lines.push(format!(
                "- {} ({} symbol(s))",
                location(e),
                num(&e["nodes"])
            ));
        }
        more(lines, &data["impacted_files"], files.len(), "file(s)");
    }
    let callers = list(&data["callers"]);
    if !callers.is_empty() {
        lines.extend(["", "Direct callers of the riskiest symbols:", ""].map(str::to_owned));
        for e in callers.iter().take(5) {
            let names: Vec<_> = rows(&e["callers"])
                .iter()
                .filter(|v| v.is_string())
                .collect();
            let shown = names.len().min(3);
            let mut text = if shown == 0 {
                "?".into()
            } else {
                names[..shown]
                    .iter()
                    .map(|v| name(v))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let known = e["total"].as_i64().unwrap_or(names.len() as i64);
            if known > shown as i64 {
                text.push_str(&format!(" and {} more", grouped(known - shown as i64)));
            }
            lines.push(format!(
                "- **{}** is called by {text}",
                name(&e["qualified_name"])
            ));
        }
    }
}
fn gaps(lines: &mut Vec<String>, data: &Value) {
    lines.push(format!(
        "Test gaps ranked by how many callers and flows depend on them ({} gap(s) in all).",
        num(&data["total"])
    ));
    lines.push(String::new());
    let rows = list(&data["hotspots"]);
    if rows.is_empty() {
        lines.push("_No test gaps._".into());
        return;
    }
    for e in rows.iter().take(5) {
        let coverage = if e["coverage"] == "indirect" {
            "reached only through a caller"
        } else {
            "no tested caller found"
        };
        lines.push(format!(
            "- **{}** ({}): {} caller(s), {} flow(s), {coverage}",
            name(&e["qualified_name"]),
            location(e),
            num(&e["callers"]),
            num(&e["flows"])
        ));
    }
    more(lines, &data["total"], rows.len(), "gap(s)");
}
fn graph(lines: &mut Vec<String>, data: &Value) {
    let languages: Vec<_> = rows(&data["languages"])
        .iter()
        .filter_map(Value::as_str)
        .map(|s| escape(s, 40))
        .collect();
    let langs = if languages.is_empty() {
        String::new()
    } else {
        format!("; languages: {}", languages.join(", "))
    };
    let igraph = data["igraph_installed"].as_bool();
    let method = match data["community_detector"].as_str() {
        Some("leiden") => "found by Leiden (igraph)".into(),
        Some("file") => format!(
            "found by file-based grouping{}",
            if igraph == Some(false) {
                " (igraph is not installed)"
            } else {
                ""
            }
        ),
        Some(s) if !s.is_empty() => format!("found by {}", escape(s, 40)),
        _ => format!(
            "method not recorded (graph built before it was tracked){}",
            match igraph {
                Some(true) => "; igraph is installed",
                Some(false) => "; igraph is not installed",
                None => "",
            }
        ),
    };
    lines.push(format!(
        "- {} nodes, {} edges, {} files{langs}",
        num(&data["nodes"]),
        num(&data["edges"]),
        num(&data["files"])
    ));
    lines.push(format!(
        "- {} communities, {method}",
        num(&data["communities"])
    ));
    lines.push(format!("- {} execution flows", num(&data["flows"])));
    let build = escape(or(&data["build_type"], ""), 20);
    lines.push(format!(
        "- Last {build}{}build {}; code-review-graph {}, schema {}",
        if build.is_empty() { "" } else { " " },
        escape(or(&data["last_updated"], "?"), 40),
        escape(or(&data["version"], "?"), 40),
        num(&data["schema_version"])
    ));
}

pub fn render(section: &str, heading: &str, data: &Value) -> Vec<String> {
    let mut lines = vec![format!("#### {heading}"), String::new()];
    match section {
        "risk" => risks(&mut lines, data),
        "communities" => community(&mut lines, data),
        "hubs" => hubs(&mut lines, data),
        "coupling" => coupling(&mut lines, data),
        "impact" => impact(&mut lines, data),
        "gaps" => gaps(&mut lines, data),
        "graph" => graph(&mut lines, data),
        _ => unreachable!(),
    }
    lines
}
