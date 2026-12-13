use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Vcs {
    Git,
    Svn,
    None,
}

// The current directory and explicit repository paths are already resolved.
// HOME can still point through a symlink, e.g. /var on macOS.
pub fn enclosing_home(path: &Path) -> Option<PathBuf> {
    let home = std::env::home_dir()?;
    let home = if path.starts_with(&home) {
        home
    } else {
        home.canonicalize().ok()?
    };
    (path != home && path.starts_with(&home)).then_some(home)
}

pub(super) fn bound_search(command: &mut std::process::Command, root: &Path) {
    if root.join(".git").exists() {
        return;
    }
    let Some(home) = enclosing_home(root) else {
        return;
    };
    let existing = std::env::var_os("GIT_CEILING_DIRECTORIES");
    let paths = std::iter::once(home).chain(existing.iter().flat_map(std::env::split_paths));
    if let Ok(value) = std::env::join_paths(paths) {
        command.env("GIT_CEILING_DIRECTORIES", value);
    }
}

fn discover(path: &Path, include_graph: bool) -> Option<(&Path, Vcs)> {
    let home = enclosing_home(path);
    let mut local = true;
    for dir in path.ancestors() {
        // Both the dotfiles checkout and the global registry can look like projects.
        local &= home.as_deref() != Some(dir);
        let vcs = Vcs::at(dir, local);
        if vcs != Vcs::None || (local && include_graph && dir.join(".code-review-graph").exists()) {
            return Some((dir, vcs));
        }
    }
    None
}

pub fn project_root(path: &Path) -> Option<PathBuf> {
    discover(path, true).map(|(dir, _)| dir.to_owned())
}

impl Vcs {
    fn at(dir: &Path, allow_git: bool) -> Self {
        if allow_git && dir.join(".git").exists() {
            Self::Git
        } else if dir.join(".svn").exists() {
            Self::Svn
        } else {
            Self::None
        }
    }

    pub fn detect(path: &Path) -> Self {
        discover(path, false).map_or(Self::None, |(_, vcs)| vcs)
    }
}
