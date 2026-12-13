use super::{Ranked, clean};
use anyhow::Result;
use regex::Regex;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;
use std::{collections::HashSet, path::Path, sync::LazyLock};

fn identifier_patterns(unicode: bool) -> [Regex; 3] {
    [
        r"\b[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)+\b",
        r"\b[a-z][a-z0-9]*(?:_[a-z0-9]+)+\b",
        r"\b[A-Z][a-z0-9]+(?:[A-Z][a-z0-9]+)+\b",
    ]
    .map(|p| {
        regex::RegexBuilder::new(p)
            .unicode(unicode)
            .build()
            .unwrap()
    })
}

static ASCII_IDENTIFIERS: LazyLock<[Regex; 3]> = LazyLock::new(|| identifier_patterns(false));
static IDENTIFIERS: LazyLock<[Regex; 3]> = LazyLock::new(|| identifier_patterns(true));
static EXACT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z_][\w.]*$").unwrap());
static TEST_FILENAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^test_.*\.py$|_test\.py$|^conftest\.py$|\.(?:test|spec|stories)\.[cm]?[jt]sx?$|_test\.go$|_(?:test|spec)\.rb$|[a-z0-9]Tests?\.(?:java|kt|kts|scala|groovy|cs)$|[a-z0-9]Test\.php$|_test\.dart$|^test[_-].*\.[rR]$|(?i:\.tests\.ps1)$|[_.]test\.resi?$|^runtests\.jl$"
).unwrap()
});

fn words(text: &str) -> HashSet<String> {
    let mut words = HashSet::new();
    for run in text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        words.insert(run.to_ascii_lowercase());
        let bytes = run.as_bytes();
        let mut start = 0;
        for i in 1..bytes.len() {
            if bytes[i].is_ascii_uppercase()
                && (!bytes[i - 1].is_ascii_uppercase()
                    || bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase))
            {
                words.insert(run[start..i].to_ascii_lowercase());
                start = i;
            }
        }
        if start > 0 {
            words.insert(run[start..].to_ascii_lowercase());
        }
    }
    words
}

#[derive(Serialize)]
pub(super) struct Candidate {
    name: String,
    qualified_name: String,
    kind: String,
    file_path: String,
    line_start: i64,
    line_end: i64,
    language: String,
    params: Option<String>,
    return_type: Option<String>,
    signature: Option<String>,
    score: f64,
}

impl Candidate {
    pub(super) fn render(mut self) -> Value {
        self.name = clean(&self.name, 256);
        self.qualified_name = clean(&self.qualified_name, 256);
        self.score = (self.score * 1e6).round_ties_even() / 1e6;
        serde_json::json!(self)
    }
}

pub(in crate::cli) fn test_file(root: &Path, path: &Path) -> bool {
    if TEST_FILENAME.is_match(
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .as_ref(),
    ) {
        return true;
    }
    let relative = path.strip_prefix(root).unwrap_or(path);
    if relative.is_absolute() {
        return false;
    }
    let Some(parent) = relative.parent() else {
        return false;
    };
    let mut test = false;
    for part in parent {
        match part.to_str() {
            Some(
                "tests" | "__tests__" | "e2e_test" | "e2e_tests" | "e2e-test" | "e2e-tests"
                | "testthat",
            ) => return true,
            Some("spec" | "specs")
                if matches!(
                    path.extension().and_then(|v| v.to_str()),
                    Some("rb" | "rake")
                ) =>
            {
                return true;
            }
            Some("test") => test = true,
            _ => {}
        }
    }
    test && !root.join(parent).join("__init__.py").exists()
}

pub(in crate::cli) const TEST_INTENT: &[&str] = &[
    "test", "tests", "tested", "testing", "spec", "specs", "fixture", "fixtures", "mock", "mocks",
    "stub", "stubs", "coverage",
];

pub(in crate::cli) fn identifiers(query: &str) -> Vec<String> {
    if !query.contains(['.', '_'])
        && query
            .bytes()
            .filter(u8::is_ascii_uppercase)
            .nth(1)
            .is_none()
    {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    // Compiling Unicode word boundaries dominates a short, one-shot CLI query.
    let patterns = if query.is_ascii() {
        &ASCII_IDENTIFIERS
    } else {
        &IDENTIFIERS
    };
    patterns
        .iter()
        .flat_map(|pattern| pattern.find_iter(query))
        .map(|m| m.as_str().to_lowercase())
        .filter(|s| s.chars().count() >= 3 && seen.insert(s.clone()))
        .collect()
}

pub(super) struct Boost<'a> {
    query: &'a str,
    dotted: Option<String>,
    exact: bool,
    lower: String,
    words: HashSet<String>,
    identifiers: Vec<String>,
    pub(super) test_intent: bool,
    pub(super) json_intent: bool,
}

impl<'a> Boost<'a> {
    pub(super) fn new(query: &'a str, kind: Option<&str>) -> Self {
        let words = words(query);
        let test_intent = kind == Some("Test") || TEST_INTENT.iter().any(|s| words.contains(*s));
        let identifiers = identifiers(query);
        let lower = query.trim().to_lowercase();
        let json_intent = kind == Some("JsonPath")
            || query.trim_start().starts_with('$')
            || lower.contains(".json");
        let trimmed = query.trim();
        let exact = if trimmed.is_ascii() {
            let mut bytes = trimmed.bytes();
            bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
        } else {
            EXACT.is_match(trimmed)
        };
        Self {
            query: trimmed,
            dotted: query.contains('.').then(|| query.to_lowercase()),
            exact,
            lower,
            words,
            identifiers,
            test_intent,
            json_intent,
        }
    }
    fn score(&self, node: &Candidate, symbol: &str, is_test: bool, root: &Path) -> f64 {
        let mut score = node.score;
        let name = node.name.as_str();
        let kind = node.kind.as_str();
        let qualified = if self.exact || self.dotted.is_some() || !self.identifiers.is_empty() {
            node.qualified_name.to_lowercase()
        } else {
            String::new()
        };
        let q = self.query;
        if q.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
            && q.as_bytes().get(1).is_some_and(u8::is_ascii_lowercase)
            && matches!(kind, "Class" | "Type")
        {
            score *= 1.5;
        }
        if q.contains('_') && q.bytes().any(|c| c.is_ascii_alphabetic()) && kind == "Function" {
            score *= 1.5;
        }
        if self.dotted.as_ref().is_some_and(|d| qualified.contains(d)) {
            score *= 2.;
        }
        if self.identifiers.iter().any(|s| qualified.contains(s)) {
            score *= 2.;
        }
        if !self.words.is_empty() {
            let parts = words(if symbol.is_empty() { name } else { symbol });
            let covered = self
                .words
                .iter()
                .filter(|w| {
                    parts.contains(*w) || w.len() >= 3 && parts.iter().any(|p| p.starts_with(*w))
                })
                .count();
            if covered > 0 {
                score *= 1.0 + covered as f64 / self.words.len() as f64;
                if parts == self.words {
                    score *= 2.;
                }
            }
        }
        if self.exact {
            if name.to_lowercase() == self.lower {
                score *= 4.;
            } else if qualified
                .strip_suffix(&self.lower)
                .is_some_and(|p| p.ends_with("::"))
            {
                score *= 3.;
            }
        }
        if node.language == "json" && !self.json_intent {
            score *= 0.25;
        }
        if !self.test_intent
            && (kind == "Test" || is_test || test_file(root, Path::new(&node.file_path)))
        {
            score *= 0.4;
        }
        score
    }

    pub(super) fn rerank(
        &self,
        conn: &Connection,
        root: &Path,
        hits: Ranked,
        window: usize,
    ) -> Result<Vec<(i64, Candidate)>> {
        let ids: Vec<_> = hits.iter().map(|(id, _)| *id).collect();
        // The stable sort uses the incoming rank to break ties. Keep that order across the batch.
        let mut get = conn.prepare(
            "SELECT name,qualified_name,kind,file_path,line_start,line_end,COALESCE(language,''),
                    params,return_type,signature,COALESCE(symbol,''),is_test
             FROM json_each(?1) h CROSS JOIN nodes n ON n.id = h.value ORDER BY h.key",
        )?;
        let mut rows = get.query([serde_json::to_string(&ids)?])?;
        let mut results = Vec::with_capacity(hits.len());
        for (id, score) in hits {
            let r = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
            let mut node = Candidate {
                name: r.get(0)?,
                qualified_name: r.get(1)?,
                kind: r.get(2)?,
                file_path: r.get(3)?,
                line_start: r.get(4)?,
                line_end: r.get(5)?,
                language: r.get(6)?,
                params: r.get(7)?,
                return_type: r.get(8)?,
                signature: r.get(9)?,
                score,
            };
            node.score = self.score(&node, &r.get::<_, String>(10)?, r.get(11)?, root);
            results.push((id, node));
        }
        results.sort_by(|a, b| b.1.score.total_cmp(&a.1.score));
        results.truncate(window);
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_fast_paths_preserve_boundaries_and_pattern_order() {
        assert_eq!(
            identifiers("verify_token A.B WidgetStore verify_token"),
            ["a.b", "verify_token", "widgetstore"]
        );
        assert_eq!(
            identifiers("café.read_file āsnake_key a.βeta"),
            ["café.read_file", "read_file"]
        );
        assert_eq!(identifiers("foo.bär"), ["foo.bär"]);
        assert!(identifiers("word x HTTP").is_empty());
    }

    #[test]
    fn exact_boost_matches_the_unicode_pattern() {
        for query in [
            "", " test ", "a.b", "_", "a.", ".a", "a-", "1", "x_1", "é", "aé", "a.βeta",
        ] {
            assert_eq!(
                Boost::new(query, None).exact,
                EXACT.is_match(query.trim()),
                "{query}"
            );
        }
    }
}
