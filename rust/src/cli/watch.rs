use super::{
    index::location::{FollowSymlinks, Location},
    store,
};
use anyhow::{Context, Result, ensure};
use clap::Args;
use code_review_graph_rs::{daemon::watch::Session, graph::discovery};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
#[derive(Args)]
pub(super) struct Options {
    #[command(flatten)]
    location: Location,
    #[arg(long, value_parser=["local", "openai", "google", "minimax", "voyage"])]
    embedding_provider: Option<String>,
    #[arg(long)]
    embedding_model: Option<String>,
    #[command(flatten)]
    links: FollowSymlinks,
}

fn previous_files(session: &Session) -> Result<BTreeSet<String>> {
    let old = session.root.join(".code-review-graph.db");
    let db = if !session.database.exists()
        && session.database == session.root.join(".code-review-graph/graph.db")
        && old.exists()
    {
        &old
    } else {
        &session.database
    };
    if !db.is_file() || db.metadata()?.len() == 0 {
        return Ok(BTreeSet::new());
    }
    let conn = store::open(db)?;
    let mut query = conn.prepare("SELECT file_path FROM nodes WHERE kind='File'")?;
    let mut files = BTreeSet::new();
    for row in query.query_map([], |r| r.get::<_, String>(0))? {
        let path = PathBuf::from(row?);
        let local = path
            .strip_prefix(&session.root)
            .with_context(|| format!("graph contains files outside {}", session.root.display()))?;
        files.insert(
            local
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/"),
        );
    }
    Ok(files)
}

pub(super) fn foreground(options: Options) -> Result<()> {
    if options.embedding_provider.is_some() != options.embedding_model.is_some() {
        eprintln!(
            "usage: code-review-graph [-h] [-v] <command> ...\ncode-review-graph: error: --embedding-provider and --embedding-model must be supplied together"
        );
        std::process::exit(2);
    }
    let root = super::root(options.location.repo.as_deref(), false)?;
    let db = store::database(&root, options.location.data_dir.as_deref());
    let legacy = options.location.data_dir.is_none()
        && db == root.join(".code-review-graph/graph.db")
        && root.join(".code-review-graph.db").is_file();
    ensure!(
        db.is_file() || legacy,
        "No graph found at {}. Run `code-review-graph build` first.",
        db.display()
    );
    if db.is_file() && db.metadata()?.len() > 0 {
        store::check_root(&store::open(&db)?, &db, &root)?;
    }
    let session = Session {
        root,
        database: db,
        follow: discovery::follow_links(options.links.explicit()),
        embedding: options.embedding_provider.zip(options.embedding_model),
    };
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        signal_hook::flag::register(signal, stop.clone())?;
    }
    session.run(&stop, Some(previous_files(&session)?))
}

pub(super) fn with_auto(root: &Path, auto: bool, serve: impl FnOnce() -> Result<()>) -> Result<()> {
    if !auto {
        return serve();
    }
    let session = Session {
        root: root.to_owned(),
        database: store::database(root, None),
        follow: discovery::follow_links(None),
        embedding: None,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let handle = thread::Builder::new()
        .name("crg-watch".into())
        .spawn(move || {
            if let Err(error) =
                previous_files(&session).and_then(|files| session.run(&worker_stop, Some(files)))
            {
                eprintln!(
                    "ERROR: Auto-watch for {} stopped: {error:#}",
                    session.root.display()
                );
            }
        })?;
    eprintln!("INFO: Auto-watch started for {}", root.display());
    let served = serve();
    stop.store(true, Ordering::Relaxed);
    handle
        .join()
        .map_err(|_| anyhow::anyhow!("auto-watch thread panicked"))?;
    served
}
