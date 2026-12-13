use super::{Connection, Path, Result, clean};

struct Query {
    suffixes: [String; 2],
    files: [Vec<String>; 2],
    matched: bool,
}

impl Query {
    fn new(root: &Path, input: &str) -> Self {
        let raw = input.replace('\\', "/");
        let path = Path::new(&raw);
        let alternate = if path.is_absolute() {
            path.strip_prefix(root).unwrap_or(path).to_path_buf()
        } else {
            root.join(path)
        };
        Self {
            suffixes: [raw, alternate.to_string_lossy().into_owned()],
            files: Default::default(),
            matched: false,
        }
    }
}

fn matches_suffix(file: &str, suffix: &str) -> bool {
    // SQLite lower() folds ASCII only and substr(path, -length('')) returns the whole path.
    if suffix.is_empty() {
        return file.is_empty();
    }
    let start = file.len().saturating_sub(suffix.len());
    file.as_bytes()[start..].eq_ignore_ascii_case(suffix.as_bytes())
}

pub(super) fn resolve(
    conn: &Connection,
    root: &Path,
    inputs: &[String],
) -> Result<(Vec<String>, Vec<String>)> {
    if inputs.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut queries: Vec<_> = inputs.iter().map(|f| Query::new(root, f)).collect();
    let mut paths = conn.prepare("SELECT DISTINCT file_path FROM nodes ORDER BY file_path")?;
    let mut rows = paths.query([])?;
    while let Some(row) = rows.next()? {
        let file = row.get_ref(0)?.as_str()?;
        let mut claimed = false;
        for query in &mut queries {
            if let Some(i) = query.suffixes.iter().position(|s| matches_suffix(file, s)) {
                // Overlapping suffixes count as matches, but the first one owns the file.
                query.matched = true;
                if !claimed {
                    query.files[i].push(file.to_owned());
                    claimed = true;
                }
            }
        }
    }
    let mut resolved = Vec::new();
    let mut unmatched = Vec::new();
    for (input, query) in inputs.iter().zip(queries) {
        if !query.matched && !unmatched.contains(input) {
            unmatched.push(clean(input).replace('\n', " "));
        }
        for files in query.files {
            resolved.extend(files);
        }
    }
    Ok((resolved, unmatched))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_suffixes_preserve_literal_characters_and_first_match_order() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE nodes(file_path TEXT);
             INSERT INTO nodes VALUES ('/repo/sub/F_%.py'),('/a/sub/f_%.PY'),
                ('/a/sub/f_%.PY'),('/repo/sub/foo.py'),('/repo/other.py');",
        )?;
        let inputs = [
            "/repo/sub/F_%.py",
            "sub\\f_%.py",
            "other.py",
            "missing",
            "missing",
        ]
        .map(str::to_owned);
        let (resolved, unmatched) = resolve(&db, Path::new("/repo"), &inputs)?;
        assert_eq!(
            resolved,
            ["/repo/sub/F_%.py", "/a/sub/f_%.PY", "/repo/other.py"]
        );
        assert_eq!(unmatched, ["missing"]);
        Ok(())
    }

    #[test]
    fn path_matching_folds_only_ascii_and_preserves_empty_suffix_behavior() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE nodes(file_path TEXT);
             INSERT INTO nodes VALUES ('/repo/Écho.PY'),('/repo/español.py'),('/repo/sample.py');",
        )?;
        let inputs = ["", "écho.py", "ÉCHO.py", "ol.py", "ñol.py"].map(str::to_owned);
        let (resolved, unmatched) = resolve(&db, Path::new("/repo"), &inputs)?;
        assert_eq!(resolved, ["/repo/Écho.PY", "/repo/español.py"]);
        assert_eq!(unmatched, ["", "écho.py"]);
        Ok(())
    }
}
