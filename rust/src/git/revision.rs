use std::path::Path;
use std::process::Command;

pub(crate) fn exists(root: &Path, sha: &str) -> bool {
    git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{sha}^{{commit}}"),
        ],
    )
    .is_some()
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub(crate) fn current(root: &Path) -> Option<(String, Option<String>)> {
    if let Some(output) = git(root, &["rev-parse", "HEAD", "--abbrev-ref", "HEAD"])
        && let Some((sha, branch)) = output.split_once('\n')
        && !branch.contains('\n')
    {
        return Some((sha.trim().to_owned(), Some(branch.trim().to_owned())));
    }
    // Preserve SHA updates even when Git cannot abbreviate the branch.
    let sha = git(root, &["rev-parse", "--verify", "HEAD"])?;
    Some((sha, git(root, &["rev-parse", "--abbrev-ref", "HEAD"])))
}

#[test]
fn revision_matches_individual_git_probes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for args in [
        &["init", "-q", "-b", "test/topic"][..],
        &["commit", "-qm", "fixture", "--allow-empty"],
        &["checkout", "-q", "--detach", "HEAD"],
    ] {
        let result = Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=hooks-disabled",
            ])
            .args(args)
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let expected = git(root, &["rev-parse", "--verify", "HEAD"])
            .map(|sha| (sha, git(root, &["rev-parse", "--abbrev-ref", "HEAD"])));
        assert_eq!(current(root), expected);
    }
    Ok(())
}
