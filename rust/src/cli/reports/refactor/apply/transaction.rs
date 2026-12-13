use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path};
use tempfile::{NamedTempFile, TempPath};

pub(super) struct Change<'a> {
    lexical: &'a Path,
    target: &'a Path,
    before: Vec<u8>,
    after: Vec<u8>,
    staged: TempPath,
}

fn stage(target: &Path, contents: &[u8]) -> Result<TempPath> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow::anyhow!("missing file parent"))?;
    let permissions = target.metadata()?.permissions();
    ensure!(!permissions.readonly(), "file is read-only");
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(contents)?;
    temp.flush()?;
    temp.as_file().set_permissions(permissions)?;
    Ok(temp.into_temp_path())
}

impl<'a> Change<'a> {
    pub(super) fn prepare(
        lexical: &'a Path,
        target: &'a Path,
        before: Vec<u8>,
        after: Vec<u8>,
    ) -> Result<Self> {
        let staged = stage(target, &after)?;
        Ok(Self {
            lexical,
            target,
            before,
            after,
            staged,
        })
    }

    fn check(&self, expected: &[u8]) -> Result<()> {
        ensure!(
            self.lexical.canonicalize()? == self.target && fs::read(self.target)? == expected,
            "source changed during refactoring"
        );
        Ok(())
    }

    fn install(&self) -> Result<()> {
        self.check(&self.before)?;
        fs::rename(&self.staged, self.target)?;
        Ok(())
    }

    fn restore(&self) -> Result<()> {
        if fs::read(self.target)? == self.before {
            return Ok(());
        }
        let original = stage(self.target, &self.before)?;
        // A concurrent edit must survive even if we can no longer roll this file back.
        self.check(&self.after)?;
        original.persist(self.target)?;
        Ok(())
    }

    pub(super) fn commit(changes: Vec<Self>) -> Result<(), Value> {
        for (i, change) in changes.iter().enumerate() {
            if let Err(error) = change.install() {
                let unrestored: Vec<_> = changes[..i]
                    .iter()
                    .rev()
                    .filter(|done| done.restore().is_err())
                    .map(|done| done.lexical)
                    .collect();
                return Err(failure(
                    &change.lexical.to_string_lossy(),
                    &error,
                    &unrestored,
                ));
            }
        }
        Ok(())
    }
}

pub(super) fn failure(file: &str, error: &anyhow::Error, unrestored: &[&Path]) -> Value {
    let recovery = if unrestored.is_empty() {
        "No edits were left in place."
    } else {
        "Some files could not be restored. Review files_not_restored before retrying."
    };
    json!({"status":"error", "error":format!("Could not write {file}: {error}. {recovery}"),
        "applied":0, "edits_applied":0, "files_modified":[], "files_not_restored":unrestored})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_conflict_restores_prior_file_and_preserves_other_writer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let a = root.join("a");
        let b = root.join("b");
        let before = b"\xef\xbb\xbfhelper\r\n";
        let mut plan = Vec::new();
        for file in [&a, &b] {
            fs::write(file, before)?;
            plan.push(Change::prepare(
                file,
                file,
                before.to_vec(),
                b"renamed".to_vec(),
            )?);
        }
        fs::write(&b, b"other writer")?;
        let error = Change::commit(plan).unwrap_err();
        assert_eq!(error["files_not_restored"], json!([]));
        assert_eq!(fs::read(a)?, before);
        assert_eq!(fs::read(b)?, b"other writer");
        assert_eq!(fs::read_dir(root)?.count(), 2);
        Ok(())
    }

    #[test]
    fn rollback_cannot_clobber_a_concurrent_edit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().canonicalize()?.join("file");
        fs::write(&path, b"old")?;
        let edit = Change::prepare(&path, &path, b"old".to_vec(), b"new".to_vec())?;
        edit.install()?;
        fs::write(&path, b"other writer")?;
        assert!(edit.restore().is_err());
        assert_eq!(fs::read(path)?, b"other writer");
        Ok(())
    }
}
