use anyhow::Result;
use code_review_graph_rs::git::Vcs;
use rusqlite::Connection;
use std::collections::HashSet;
use std::path::Path;
use std::process::{Child, Command, Stdio};

pub(super) struct Scan(Option<Child>);

impl Scan {
    pub(super) fn start(root: &Path) -> Self {
        let child = if Vcs::detect(root) == Vcs::Git {
            Command::new("git")
                .current_dir(root)
                .args([
                    "ls-files",
                    "--others",
                    "--exclude-standard",
                    "-z",
                    "--",
                    ".",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()
        } else {
            None
        };
        Self(child)
    }

    pub(super) fn count(mut self, conn: &Connection, root: &Path) -> Option<usize> {
        let output = self.0.take()?.wait_with_output().ok()?;
        if !output.status.success() {
            return None;
        }
        count(conn, root, &output.stdout).ok()
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        // A stale HEAD or mtime takes precedence. Cancel and reap the speculative walk.
        if let Some(child) = &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn count(conn: &Connection, root: &Path, files: &[u8]) -> Result<usize> {
    if files.is_empty() {
        return Ok(0);
    }
    let indexed = conn
        .prepare("SELECT file_path FROM nodes WHERE kind='File'")?
        .query_map([], |r| Ok(root.join(r.get::<_, String>(0)?)))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    let extensions: HashSet<_> = indexed.iter().filter_map(|s| s.extension()).collect();
    let mut ignore = ignore::gitignore::GitignoreBuilder::new(root);
    ignore.add(root.join(".code-review-graphignore"));
    let ignore = ignore.build()?;
    let raw = String::from_utf8_lossy(files);
    let count = raw
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(Path::new)
        .filter(|s| {
            s.extension().is_some_and(|e| extensions.contains(e))
                && !indexed.contains(&root.join(s))
                && !ignore.matched_path_or_any_parents(s, false).is_ignore()
                && !s.iter().any(|n| {
                    [
                        "node_modules",
                        "target",
                        "dist",
                        "build",
                        ".code-review-graph",
                        ".venv",
                        "vendor",
                        "__pycache__",
                    ]
                    .iter()
                    .any(|known| n == *known)
                })
        })
        .count();
    Ok(count)
}

#[test]
fn scan_counts_only_missing_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE nodes(kind TEXT, file_path TEXT);
         INSERT INTO nodes VALUES ('File', 'known.rs');",
    )?;
    std::fs::write(root.join(".code-review-graphignore"), "generated/\n")?;
    let paths = b"known.rs\0other.rb\0missing.rs\0generated/x.rs\0sub/new file.rs\0target/x.rs\0";
    assert_eq!(count(&conn, root, paths)?, 2);
    assert_eq!(count(&conn, root, b"")?, 0);
    Ok(())
}
