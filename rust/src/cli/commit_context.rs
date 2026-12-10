use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};

const MAX_RESPONSE: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
struct ImportResponse {
    schema_version: u32,
    commits: Vec<ImportedCommit>,
}

#[derive(Deserialize)]
struct ImportedCommit {
    sha: String,
    native_authorship: Option<String>,
    authorship: Option<Value>,
}

#[derive(Serialize)]
struct CommitContext {
    schema_version: u32,
    sha: String,
    native_attestations: Option<String>,
    entire_checkpoints: Vec<Checkpoint>,
    sessions: Vec<SessionGroup>,
}

#[derive(Serialize)]
struct Checkpoint {
    id: String,
    source_ref: Option<String>,
    source_oid: Option<String>,
    links: Vec<String>,
    unavailable_sessions: Option<u64>,
}

#[derive(Default, Serialize)]
struct SessionGroup {
    harness: Option<String>,
    session_id: Option<String>,
    evidence: Vec<Evidence>,
    observed_tool_calls: Vec<ToolCall>,
}

#[derive(Serialize)]
struct Evidence {
    source: &'static str,
    record_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkpoint_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_oid: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    links: Vec<String>,
    record: Value,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
struct ToolCall {
    id: Option<String>,
    name: String,
}

type Groups = BTreeMap<(String, String, usize), SessionGroup>;

pub(super) fn run(root: &Path, revision: &str, git_ai: Option<&Path>, json: bool) -> Result<()> {
    ensure!(
        !revision.is_empty() && !revision.starts_with('-') && !revision.contains(".."),
        "commit-context requires one commit or revision"
    );
    let executable = match git_ai {
        Some(path) => path
            .canonicalize()
            .context("resolve the Git AI executable")?,
        None => "git-ai".into(),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let bytes = runtime.block_on(read_import(root, &executable, revision))?;
    let response: ImportResponse =
        serde_json::from_slice(&bytes).context("invalid Git AI import response")?;
    ensure!(
        response.schema_version == 1,
        "unsupported Git AI import schema"
    );
    let [commit]: [ImportedCommit; 1] = response
        .commits
        .try_into()
        .ok()
        .context("Git AI did not return exactly one commit")?;
    ensure!(
        is_oid(&commit.sha),
        "Git AI did not return a full commit SHA"
    );
    ensure!(
        !is_oid(revision) || commit.sha.eq_ignore_ascii_case(revision),
        "Git AI returned a different commit SHA"
    );
    let report = group_commit(commit)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_terminal(&report);
    }
    Ok(())
}

async fn read_import(root: &Path, executable: &Path, revision: &str) -> Result<Vec<u8>> {
    let mut child = Command::new(executable)
        .current_dir(root)
        .args(["import", "--read", revision])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("start Git AI; use --git-ai to select a build with local import support")?;
    let stdout = child.stdout.take().context("Git AI stdout unavailable")?;
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut bytes = Vec::new();
        stdout
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .await?;
        ensure!(
            bytes.len() as u64 <= MAX_RESPONSE,
            "Git AI response exceeds 16 MiB"
        );
        ensure!(
            child.wait().await?.success(),
            "git-ai import --read failed; verify the revision and the Git AI build"
        );
        Ok(bytes)
    })
    .await
    .context("git-ai import --read timed out")?
}

fn is_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn group_commit(commit: ImportedCommit) -> Result<CommitContext> {
    let mut groups = Groups::new();
    let mut unidentified = 0;
    let mut native_attestations = None;
    let mut entire_checkpoints = Vec::new();
    if let Some(text) = &commit.native_authorship {
        let (attestations, metadata) = if let Some(metadata) = text.strip_prefix("---\n") {
            ("", metadata)
        } else {
            text.split_once("\n---\n")
                .context("invalid native authorship note")?
        };
        native_attestations = Some(attestations.to_owned());
        let metadata: Value =
            serde_json::from_str(metadata).context("invalid native authorship metadata")?;
        ensure!(
            metadata["schema_version"] == "authorship/3.0.0",
            "unsupported native authorship schema"
        );
        for section in ["prompts", "sessions"] {
            for (id, record) in object_entries(&metadata[section]) {
                let identity = &record["agent_id"];
                let group = session_group(
                    &mut groups,
                    &mut unidentified,
                    string(&identity["tool"]),
                    string(&identity["id"]),
                );
                group.evidence.push(Evidence {
                    source: "git_ai",
                    record_id: id.clone(),
                    checkpoint_id: None,
                    source_ref: None,
                    source_oid: None,
                    links: Vec::new(),
                    record: record.clone(),
                });
            }
        }
    }

    if let Some(metadata) = &commit.authorship {
        ensure!(
            metadata["schema_version"] == "authorship/3.0.0",
            "unsupported imported authorship schema"
        );
        for (checkpoint_id, checkpoint) in object_entries(&metadata["external_context"]["entire"]) {
            let links: Vec<String> = checkpoint["links"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(string)
                .map(str::to_owned)
                .collect();
            entire_checkpoints.push(Checkpoint {
                id: checkpoint_id.clone(),
                source_ref: owned_string(&checkpoint["source_ref"]),
                source_oid: owned_string(&checkpoint["source_oid"]),
                links: links.clone(),
                unavailable_sessions: checkpoint["unavailable_sessions"].as_u64(),
            });
            for (id, record) in object_entries(&checkpoint["sessions"]) {
                let group = session_group(
                    &mut groups,
                    &mut unidentified,
                    string(&record["agent"]),
                    string(&record["session_id"]),
                );
                group.evidence.push(Evidence {
                    source: "entire",
                    record_id: id.clone(),
                    checkpoint_id: Some(checkpoint_id.clone()),
                    source_ref: owned_string(&checkpoint["source_ref"]),
                    source_oid: owned_string(&checkpoint["source_oid"]),
                    links: links.clone(),
                    record: record.clone(),
                });
            }
        }
    }
    let mut sessions: Vec<_> = groups.into_values().collect();
    for session in &mut sessions {
        session.observed_tool_calls = observed_tool_calls(&session.evidence)?;
    }
    Ok(CommitContext {
        schema_version: 1,
        sha: commit.sha,
        native_attestations,
        entire_checkpoints,
        sessions,
    })
}

fn object_entries(value: &Value) -> impl Iterator<Item = (&String, &Value)> {
    value.as_object().into_iter().flatten()
}

fn string(value: &Value) -> Option<&str> {
    value.as_str().filter(|v| !v.is_empty())
}

fn owned_string(value: &Value) -> Option<String> {
    string(value).map(str::to_owned)
}

fn session_group<'a>(
    groups: &'a mut Groups,
    unidentified: &mut usize,
    harness: Option<&str>,
    id: Option<&str>,
) -> &'a mut SessionGroup {
    let harness = harness.map(|name| match name {
        "Codex" => "codex".to_owned(),
        "Claude Code" => "claude".to_owned(),
        "Cursor" => "cursor".to_owned(),
        "OpenCode" => "opencode".to_owned(),
        _ => name.to_owned(),
    });
    let key = match (&harness, id) {
        (Some(harness), Some(id)) => (harness.clone(), id.to_owned(), 0),
        _ => {
            *unidentified += 1;
            (String::new(), String::new(), *unidentified)
        }
    };
    groups.entry(key).or_insert_with(|| SessionGroup {
        harness,
        session_id: id.map(str::to_owned),
        ..SessionGroup::default()
    })
}

fn observed_tool_calls(evidence: &[Evidence]) -> Result<Vec<ToolCall>> {
    let mut calls = Vec::new();
    let mut seen = BTreeSet::new();
    for item in evidence.iter().filter(|item| {
        item.links
            .iter()
            .any(|link| matches!(link.as_str(), "trailer" | "explicit_attachment"))
    }) {
        if let Some(records) = item.record["tool_calls"].as_array() {
            for record in records {
                let call: ToolCall =
                    serde_json::from_value(record.clone()).context("invalid tool-call evidence")?;
                if call.id.is_none() || seen.insert(call.clone()) {
                    calls.push(call);
                }
            }
        }
    }
    Ok(calls)
}

fn terminal_text(value: &str) -> String {
    value
        .chars()
        .filter(|ch| {
            (!ch.is_control() || matches!(ch, '\n' | '\t'))
                && !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}

fn print_terminal(report: &CommitContext) {
    println!("Commit {}", report.sha);
    if let Some(text) = &report.native_attestations
        && !text.is_empty()
    {
        println!("\nGit AI line attestations\n{}", terminal_text(text));
    }
    if report.sessions.is_empty() {
        if report.entire_checkpoints.is_empty() {
            println!(
                "No stored session context. Run git-ai import --apply for this commit to load available local sources."
            );
        } else {
            println!("No available session records for the imported checkpoints.");
            for checkpoint in &report.entire_checkpoints {
                println!(
                    "  entire {} {}",
                    terminal_text(&checkpoint.id),
                    terminal_text(&checkpoint.links.join(", "))
                );
            }
        }
    }
    for group in &report.sessions {
        println!(
            "\n{} session {}",
            terminal_text(group.harness.as_deref().unwrap_or("Unknown harness")),
            terminal_text(group.session_id.as_deref().unwrap_or("unknown"))
        );
        let mut prompts = BTreeSet::new();
        for item in &group.evidence {
            let model = if item.source == "git_ai" {
                &item.record["agent_id"]["model"]
            } else {
                &item.record["model"]
            };
            let links = item.links.join(", ");
            let identifier = item.checkpoint_id.as_deref().unwrap_or(&item.record_id);
            println!(
                "  {} {} {} {}",
                item.source,
                terminal_text(identifier),
                terminal_text(&links),
                terminal_text(model.as_str().unwrap_or(""))
            );
            if let Some(prompt) = string(&item.record["prompt_text"])
                && prompts.insert((
                    prompt,
                    links.contains("display_anchor") && item.links.len() == 1,
                ))
            {
                println!("    Prompt");
                for line in terminal_text(prompt).lines() {
                    println!("      {line}");
                }
            }
        }
        if !group.observed_tool_calls.is_empty() {
            println!("  Observed tool calls");
            for call in &group.observed_tool_calls {
                println!(
                    "    {} {}",
                    terminal_text(&call.name),
                    terminal_text(call.id.as_deref().unwrap_or(""))
                );
            }
        }
    }
}
