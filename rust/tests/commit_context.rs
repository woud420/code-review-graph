#![cfg(unix)]

use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn commit_context_groups_exact_sessions_and_keeps_source_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let sha = "a".repeat(40);
    let native = format!(
        "src/lib.rs\n  example 2-5\n---\n{}",
        json!({
            "schema_version":"authorship/3.0.0", "prompts":{"example":{"agent_id":{"tool":"codex","id":"shared","model":"native-model"}}},
            "sessions":{"other":{"agent_id":{"tool":"cursor","id":"shared","model":"cursor-model"}}}
        })
    );
    let activity = json!({"agent":"Codex", "session_id":"shared", "model":"entire-model", "turn_id":"turn-1",
        "prompt_text":"Fix the retry.", "tool_calls":[{"id":"call-1","name":"read_file"}]});
    let payload = json!({"schema_version":1,"commits":[{"sha":sha,"native_authorship":native,
    "authorship":{"schema_version":"authorship/3.0.0","external_context":{"entire":{
        "checkpoint-a":{"source_oid":"oid-a","links":["trailer"],"sessions":{"shared":activity}},
        "checkpoint-b":{"source_oid":"oid-b","links":["explicit_attachment"],"sessions":{"shared":activity}},
        "checkpoint-c":{"source_oid":"oid-c","links":["display_anchor"],"sessions":{"shared":{
            "agent":"Codex","session_id":"shared","prompt_text":"Display-only prompt","tool_calls":[{"id":"call-2","name":"anchor_tool"}]}}}
    }}}}]});
    let helper = dir.path().join("git-ai-fixture");
    fs::write(&helper, format!("#!/bin/sh\n[ \"$*\" = 'import --read HEAD' ] || exit 1\ncat <<'DATA'\n{payload}\nDATA\n")).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |json: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_code-review-graph"));
        cmd.current_dir(dir.path())
            .args(["commit-context", "HEAD", "--git-ai"])
            .arg(&helper);
        if json {
            cmd.arg("--json");
        }
        let output = cmd.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let report: Value = serde_json::from_str(&run(true)).unwrap();
    assert_eq!(report["sha"], sha);
    let groups = report["sessions"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    let codex = groups
        .iter()
        .find(|group| group["harness"] == "codex")
        .unwrap();
    assert_eq!(codex["evidence"].as_array().unwrap().len(), 4);
    assert_eq!(codex["observed_tool_calls"][0]["name"], "read_file");
    assert_eq!(codex["observed_tool_calls"].as_array().unwrap().len(), 1);
    assert_eq!(report["native_attestations"], "src/lib.rs\n  example 2-5");
    let terminal = run(false);
    for expected in [
        "Fix the retry.",
        "read_file",
        "native-model",
        "entire-model",
        "display_anchor",
    ] {
        assert!(terminal.contains(expected), "missing {expected}");
    }
}

#[test]
fn a_checkpoint_without_sessions_still_shows_its_link_and_source() {
    let dir = tempfile::tempdir().unwrap();
    let helper = dir.path().join("git-ai-fixture");
    let payload = json!({"schema_version":1,"commits":[{"sha":"b".repeat(40),
    "authorship":{"schema_version":"authorship/3.0.0","external_context":{"entire":{
        "checkpoint":{"source_ref":"refs/entire/checkpoints/example","source_oid":"oid",
            "links":["display_anchor"],"unavailable_sessions":1,"sessions":{}}
    }}}}]});
    fs::write(
        &helper,
        format!("#!/bin/sh\ncat <<'DATA'\n{payload}\nDATA\n"),
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_code-review-graph"))
        .current_dir(dir.path())
        .args(["commit-context", "--json", "--git-ai"])
        .arg(&helper)
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(out.status.success());
    assert_eq!(
        result["entire_checkpoints"][0]["links"],
        json!(["display_anchor"])
    );
    assert_eq!(result["entire_checkpoints"][0]["unavailable_sessions"], 1);
    assert_eq!(result["sessions"], json!([]));
    assert_eq!(result["native_attestations"], Value::Null);
}
