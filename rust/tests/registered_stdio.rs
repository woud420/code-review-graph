use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdout, Command},
    time::timeout,
};

fn cli(workspace: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_code-review-graph"));
    cmd.current_dir(workspace)
        .env_clear()
        .env("HOME", workspace)
        .env("PATH", workspace.join("empty"))
        .env("CRG_HOME", workspace.join("registry"))
        .env("CRG_REPO_ROOT", workspace)
        .kill_on_drop(true);
    cmd
}

async fn change_registry(workspace: &Path, action: &str, repo: &Path) -> Result<()> {
    let out = cli(workspace).arg(action).arg(repo).output().await?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

struct Session {
    server: Child,
    replies: Lines<BufReader<ChildStdout>>,
    id: u64,
}

impl Session {
    async fn new(workspace: &Path) -> Result<Self> {
        let mut server = cli(workspace)
            .args(["serve", "--multi-repo"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let replies = BufReader::new(server.stdout.take().unwrap()).lines();
        let mut client = Self {
            server,
            replies,
            id: 0,
        };
        let params = json!({
            "protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"registered-stdio","version":"1"}
        });
        let hello = client.request("initialize", params).await?;
        let guide = hello["instructions"]
            .as_str()
            .context("missing MCP instructions")?;
        assert!(guide.contains("repo_root") && guide.contains("list_repos_tool"));
        client
            .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        Ok(client)
    }

    async fn send(&mut self, packet: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&packet)?;
        bytes.push(b'\n');
        self.server
            .stdin
            .as_mut()
            .unwrap()
            .write_all(&bytes)
            .await?;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}))
            .await?;
        let line = timeout(Duration::from_secs(15), self.replies.next_line())
            .await??
            .context("server closed early")?;
        let mut reply: Value = serde_json::from_str(&line)?;
        assert_eq!(reply["id"], self.id, "{reply}");
        assert!(reply["error"].is_null(), "{reply}");
        Ok(reply["result"].take())
    }

    async fn call(&mut self, name: &str, args: Value) -> Result<Value> {
        self.request("tools/call", json!({"name":name,"arguments":args}))
            .await
    }

    async fn rejects_build(&mut self, args: Value, error: &str) -> Result<()> {
        let reply = self.call("build_or_update_graph_tool", args).await?;
        assert_eq!(reply["isError"], true, "{reply}");
        let message = reply["content"][0]["text"]
            .as_str()
            .context("missing MCP error")?;
        assert!(message.contains(error), "{reply}");
        Ok(())
    }
}

#[tokio::test]
async fn routes_registered_projects_without_a_workspace_fallback() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().canonicalize()?;
    let mut session = Session::new(&workspace).await?;
    let listing = session.call("list_repos_tool", json!({})).await?;
    assert_eq!(listing["structuredContent"]["repos"], json!([]));
    fs::create_dir(workspace.join(".git"))?;
    for (args, error) in [
        (json!({}), "repo_root is required"),
        (json!({"repo_root":"first"}), "absolute path"),
        (
            json!({"repo_root":workspace}),
            "not a registered repository",
        ),
    ] {
        session.rejects_build(args, error).await?;
    }
    for name in ["first", "second"] {
        let repo = workspace.join(name);
        fs::create_dir_all(repo.join(".git"))?;
        fs::write(
            repo.join("sample.py"),
            format!("def target(): pass\ndef {name}(): target()\n"),
        )?;
        change_registry(&workspace, "register", &repo).await?;
        let reply = session
            .call("build_or_update_graph_tool", json!({"repo_root":repo}))
            .await?;
        assert_eq!(reply["structuredContent"]["status"], "ok", "{reply}");
        assert!(repo.join(".code-review-graph/graph.db").is_file());
    }
    for name in ["first", "second"] {
        let repo = workspace.join(name);
        let args = json!({"repo_root":repo,"pattern":"callers_of","target":"target"});
        let reply = session.call("query_graph_tool", args).await?;
        let results = &reply["structuredContent"]["results"];
        assert_eq!(results.as_array().unwrap().len(), 1, "{reply}");
        assert_eq!(results[0]["name"], name, "{reply}");
        change_registry(&workspace, "unregister", &repo).await?;
        session
            .rejects_build(json!({"repo_root":repo}), "not a registered repository")
            .await?;
    }
    assert!(!workspace.join(".code-review-graph").exists());
    Ok(())
}

#[tokio::test]
async fn rejects_conflicting_stdio_routing_options() -> Result<()> {
    let temp = tempfile::tempdir()?;
    for (args, env, message) in [
        (&["--repo", "."][..], "", "drop --repo"),
        (&["--auto-watch"], "", "combined with --auto-watch"),
        (&["--multi-worktree"], "", "combined with --multi-worktree"),
        (&[], "shared", "combined with CRG_DATA_DIR"),
    ] {
        let output = cli(temp.path())
            .args(["serve", "--multi-repo"])
            .args(args)
            .env("CRG_DATA_DIR", env)
            .output()
            .await?;
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains(message));
    }
    Ok(())
}
