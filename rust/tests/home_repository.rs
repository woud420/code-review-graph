use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn command(home: &Path, cwd: &Path, binary: &str) -> Command {
    let mut cmd = Command::new(binary);
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("CODEX_HOME", home.join(".codex"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(cwd);
    cmd
}

fn success(output: Output) -> Vec<u8> {
    assert!(output.status.success(), "{output:?}");
    output.stdout
}

fn init(home: &Path, root: &Path) {
    success(
        command(home, root, "git")
            .args(["init", "-q"])
            .output()
            .unwrap(),
    );
}

fn cli(home: &Path, cwd: &Path, args: &[&str]) -> Command {
    let mut cmd = command(home, cwd, env!("CARGO_BIN_EXE_code-review-graph"));
    cmd.args(args);
    cmd
}

#[test]
fn a_plain_project_ignores_the_home_checkout_and_registry() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let project = home.join("plain");
    fs::create_dir(&project).unwrap();
    init(&home, &home);
    fs::create_dir(home.join(".code-review-graph")).unwrap();
    fs::write(home.join(".gitignore"), "plain/ignored.py\n").unwrap();
    fs::write(home.join("outside.py"), "def outside(): pass\n").unwrap();
    fs::write(project.join("ignored.py"), "def inside(): pass\n").unwrap();

    let run = |args: &[&str]| cli(&home, &project, args).output().unwrap();
    let missing = run(&["status"]);
    assert_eq!(missing.status.code(), Some(1));
    let db = project.join(".code-review-graph/graph.db");
    assert!(String::from_utf8_lossy(&missing.stderr).contains(db.to_str().unwrap()));
    success(run(&["build", "--skip-postprocess"]));
    let status: serde_json::Value =
        serde_json::from_slice(&success(run(&["status", "--json"]))).unwrap();
    assert_eq!(status["files"], 1);
    assert_eq!(status["vcs"], "none");
    assert!(db.is_file());
    assert!(!home.join(".code-review-graph/graph.db").exists());

    success(run(&[
        "install",
        "--platform",
        "qoder",
        "--no-skills",
        "--no-instructions",
    ]));
    assert!(project.join(".qoder/mcp.json").is_file());
    assert!(!home.join(".git/hooks/pre-commit").exists());
    let implicit = run(&["serve", "--multi-worktree"]);
    assert_eq!(implicit.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&implicit.stderr).contains("Pass --repo"));
    success(run(&[
        "serve",
        "--multi-worktree",
        "--repo",
        home.to_str().unwrap(),
    ]));
}

#[test]
fn nested_git_and_explicit_home_remain_selectable() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let repo = home.join("repo");
    let src = repo.join("src");
    fs::create_dir_all(&src).unwrap();
    init(&home, &home);
    init(&home, &repo);
    fs::write(src.join("lib.rs"), "fn inner() {}").unwrap();
    fs::write(home.join("outer.rs"), "fn outer() {}").unwrap();
    let build = ["build", "--skip-postprocess"];
    success(cli(&home, &src, &build).output().unwrap());
    assert!(repo.join(".code-review-graph/graph.db").is_file());
    assert!(!src.join(".code-review-graph").exists());
    assert!(!home.join(".code-review-graph").exists());
    success(
        cli(&home, &src, &build)
            .arg("--repo")
            .arg(&home)
            .output()
            .unwrap(),
    );
    assert!(home.join(".code-review-graph/graph.db").is_file());
    let status = cli(&home, &src, &["status", "--json"])
        .env("CRG_REPO_ROOT", &home)
        .output()
        .unwrap();
    let status: serde_json::Value = serde_json::from_slice(&success(status)).unwrap();
    assert_eq!(status["vcs"], "git");
}
