use super::{Boost, Ranked};
use anyhow::Result;
use regex::Regex;
use rusqlite::{Connection, params};
use std::collections::HashSet;
use std::sync::LazyLock;

static PHRASE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""([^"]*)""#).unwrap());

fn expressions(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut loose = Vec::new();
    let mut cursor = 0;
    if query.contains('"') {
        for matched in PHRASE.captures_iter(query) {
            let whole = matched.get(0).unwrap();
            loose.extend(query[cursor..whole.start()].split_whitespace());
            terms.push((true, matched.get(1).unwrap().as_str()));
            cursor = whole.end();
        }
    }
    loose.extend(query[cursor..].split_whitespace());
    terms.extend(loose.into_iter().map(|term| (false, term)));
    let mut seen = HashSet::new();
    terms.retain(|(_, term)| {
        term.chars().any(|c| c.is_ascii_alphanumeric()) && seen.insert(term.to_lowercase())
    });
    if terms.len() > 12 {
        let mut indices = (0..terms.len()).collect::<Vec<_>>();
        indices.sort_by_key(|&i| {
            (
                !terms[i].0,
                if terms[i].0 {
                    0
                } else {
                    usize::MAX - terms[i].1.chars().count()
                },
                i,
            )
        });
        indices.truncate(12);
        indices.sort_unstable();
        terms = indices.into_iter().map(|i| terms[i]).collect();
    }
    let tokens = terms
        .iter()
        .map(|(phrase, text)| {
            let prefix = !phrase && text.chars().filter(|c| c.is_alphanumeric()).count() >= 3;
            format!(
                "\"{}\"{}",
                text.replace('"', "\"\""),
                if prefix { "*" } else { "" }
            )
        })
        .collect::<Vec<_>>();
    match tokens.len() {
        0 => vec![],
        1 => tokens,
        _ if terms.iter().any(|t| t.0) => vec![tokens.join(" AND ")],
        _ => vec![tokens.join(" AND "), tokens.join(" OR ")],
    }
}

pub(in crate::cli) fn fts(conn: &Connection, query: &str, limit: i64) -> Result<Ranked> {
    candidates(conn, query, None, limit, None)
}

pub(super) fn candidates(
    conn: &Connection,
    query: &str,
    kind: Option<&str>,
    limit: i64,
    boost: Option<&Boost<'_>>,
) -> Result<Ranked> {
    let mut columns = conn.prepare("PRAGMA table_info(nodes_fts)")?;
    let weights = columns
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .map(|col| match col.as_str() {
            "name" => "10.0",
            "qualified_name" => "6.0",
            "signature" => "2.0",
            "docstring" => "1.5",
            "name_tokens" => "4.0",
            _ => "1.0",
        })
        .collect::<Vec<_>>()
        .join(", ");
    if weights.is_empty() {
        return Ok(vec![]);
    }
    let sql = format!(
        "SELECT nodes_fts.rowid, -bm25(nodes_fts, {weights}) AS score,
                ((?3 AND n.language IS 'json') OR (?4 AND (n.kind='Test' OR coalesce(n.is_test,0)))) AS demoted
        FROM nodes_fts CROSS JOIN nodes n ON n.id=nodes_fts.rowid
        WHERE nodes_fts MATCH ?1 AND ((?2 IS NULL AND n.kind!='Output') OR n.kind=?2)
        AND (NOT ?5 OR NOT demoted) ORDER BY score DESC LIMIT ?6"
    );
    let mut stmt = conn.prepare(&sql)?;
    let json = boost.is_some_and(|b| !b.json_intent);
    let tests = boost.is_some_and(|b| !b.test_intent);
    let expressions = expressions(query);
    let mut fetch = |refill: bool| -> Result<(Ranked, bool)> {
        let mut hits = Vec::new();
        let mut demoted = false;
        for expr in &expressions {
            let mut rows = stmt.query(params![expr, kind, json, tests, refill, limit])?;
            while let Some(row) = rows.next()? {
                hits.push((row.get(0)?, row.get(1)?));
                demoted |= row.get::<_, bool>(2)?;
            }
            if !hits.is_empty() {
                break;
            }
        }
        Ok((hits, demoted))
    };
    let (mut hits, demoted) = fetch(false)?;
    // Reranking cannot recover source rows crowded out by tests or JSON before LIMIT.
    if demoted && hits.len() == limit as usize {
        let (others, _) = fetch(true)?;
        if others.is_empty() {
            return Ok(hits);
        }
        let ids: HashSet<_> = hits.iter().map(|(id, _)| *id).collect();
        hits.extend(others.into_iter().filter(|(id, _)| !ids.contains(id)));
        hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    }
    Ok(hits)
}
