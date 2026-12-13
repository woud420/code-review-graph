use anyhow::Result;
use std::path::Path;

#[derive(clap::Args, Default)]
pub(in crate::cli) struct Options {
    #[arg(long)]
    http: bool,
    #[arg(long)]
    host: Option<String>,
    #[arg(long)]
    port: Option<u16>,
    #[arg(long)]
    multi_repo: bool,
}

impl Options {
    pub(in crate::cli) fn run(
        self,
        repo: Option<&Path>,
        tools: Option<String>,
        auto_watch: bool,
        multi_worktree: bool,
    ) -> Result<()> {
        let error = if self.port.is_some() && !self.http {
            Some("--port requires --http")
        } else if self.host.is_some() && !self.http {
            Some("--host requires --http")
        } else if self.multi_repo && multi_worktree {
            Some("--multi-repo cannot be combined with --multi-worktree")
        } else if self.multi_repo && repo.is_some() {
            Some(
                "--multi-repo serves the repositories in the registry; drop --repo and run `code-review-graph register <path>` for each one",
            )
        } else if self.multi_repo && auto_watch {
            Some(
                "--multi-repo cannot be combined with --auto-watch; use `code-review-graph daemon` to watch several repositories",
            )
        } else if self.multi_repo
            && std::env::var("CRG_DATA_DIR").is_ok_and(|s| !s.trim().is_empty())
        {
            Some(
                "--multi-repo cannot be combined with CRG_DATA_DIR, which would put every repository's graph in one database; use per-repository Registry data_dir entries instead",
            )
        } else if multi_worktree && self.http {
            Some("--multi-worktree is only supported for stdio")
        } else {
            None
        };
        if let Some(message) = error {
            eprintln!(
                "usage: code-review-graph serve [-h] [--repo REPO] [--auto-watch]\n                               [--multi-worktree] [--tools TOOLS] [--http]\n                               [--host ADDR] [--port PORT] [--multi-repo]\ncode-review-graph serve: error: {message}"
            );
            std::process::exit(2);
        }
        if multi_worktree {
            return super::worktree::serve("serve", repo, tools, auto_watch);
        }
        if self.multi_repo {
            return self.start(None, tools);
        }
        let root = crate::cli::root(repo, false)?;
        crate::cli::watch::with_auto(&root, auto_watch, || self.start(Some(&root), tools))
    }

    fn start(self, default_root: Option<&Path>, tools: Option<String>) -> Result<()> {
        let server = super::server(default_root, tools)?;
        if self.http {
            super::http::serve(
                server,
                self.host.as_deref().unwrap_or("127.0.0.1"),
                self.port.unwrap_or(5555),
            )
        } else {
            super::stdio_server(server)
        }
    }
}
