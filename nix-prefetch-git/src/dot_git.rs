//! The `.git` directories of a checkout: made deterministic, as nixpkgs'
//! `nix-prefetch-git` makes them, or removed.

use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::git::{git, git_output};
use crate::{Error, Result};

/// Make the `.git` directory of a repo (and all submodule repos)
/// deterministic by stripping non-reproducible metadata and
/// repacking/gc-ing.
pub fn make_deterministic_repos(dir: &Path, home_dir: &TempDir) -> Result<()> {
    // Find all .git entries (directories or gitdir files) under `dir`.
    let git_entries = find_dot_git_entries(dir)?;
    for entry in &git_entries {
        // Git runs in the directory holding the `.git` entry, as upstream's
        // `dirname "$gitdir"`.
        let checkout_dir = entry.path().parent().unwrap_or(dir).to_path_buf();
        let git_dir = match entry {
            DotGit::Dir(path) => path.clone(),
            DotGit::File(path) => {
                let content = std::fs::read_to_string(path).map_err(Error::Io)?;
                let gitdir = content
                    .trim()
                    .strip_prefix("gitdir: ")
                    .ok_or_else(|| Error::NotAGitFile(path.clone()))?;
                // Relative to the directory holding the `.git` file.
                checkout_dir.join(gitdir)
            }
        };

        make_deterministic_repo(&checkout_dir, &git_dir, home_dir)?;
    }
    Ok(())
}

/// Make a single git repository deterministic.
///
/// Removes non-reproducible files, remote branches, unreachable tags,
/// and then repacks + gc's with deterministic settings.
fn make_deterministic_repo(checkout_dir: &Path, git_dir: &Path, home_dir: &TempDir) -> Result<()> {
    // Files with timestamps or other non-deterministic content, as upstream's
    // `rm -rf`.
    for path in [
        "logs",
        "hooks",
        "index",
        "FETCH_HEAD",
        "ORIG_HEAD",
        "refs/remotes/origin/HEAD",
        "config",
    ] {
        remove_if_present(&git_dir.join(path))?;
    }

    // Remove all remote branches.
    for branch in git_output(checkout_dir, home_dir, &["branch", "-r"])?.lines() {
        let branch = branch.trim();
        if !branch.is_empty() {
            git(
                checkout_dir,
                home_dir,
                &["branch", "-rD", "--end-of-options", branch],
            )?;
        }
    }

    // Delete the tags on commits that contain HEAD, except the tag HEAD is
    // on. As in nixpkgs, `head_tag` is the whole output of `--points-at`:
    // with two tags on HEAD it matches neither, and both are deleted.
    let head_tag = git_output(checkout_dir, home_dir, &["tag", "--points-at", "HEAD"])?;
    for tag in git_output(checkout_dir, home_dir, &["tag", "--contains", "HEAD"])?.lines() {
        let tag = tag.trim();
        if !tag.is_empty() && tag != head_tag {
            git(
                checkout_dir,
                home_dir,
                &["tag", "-d", "--end-of-options", tag],
            )?;
        }
    }

    // Single-threaded repack for determinism.
    git(checkout_dir, home_dir, &["config", "pack.threads", "1"])?;
    git(checkout_dir, home_dir, &["repack", "-A", "-d", "-f"])?;

    // `repack` may have written `config` again.
    remove_if_present(&git_dir.join("config"))?;

    // Garbage collect.
    git(
        checkout_dir,
        home_dir,
        &["gc", "--prune=all", "--keep-largest-pack"],
    )?;

    Ok(())
}

/// An entry named `.git` found under the checkout.
enum DotGit {
    /// A directory: the repository.
    Dir(PathBuf),
    /// A file or symlink, never recursed into. git refuses to check out a
    /// tree entry named `.git` ("invalid path '.git'", git 2.56.1), so it
    /// is a file git wrote itself: a submodule's `gitdir: <path>`.
    File(PathBuf),
}

impl DotGit {
    fn path(&self) -> &Path {
        match self {
            Self::Dir(path) | Self::File(path) => path,
        }
    }
}

/// Removes `path` as `rm -rf` does: a directory with its contents, a
/// symlink itself (never its target), nothing when it does not exist.
fn remove_if_present(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(path).map_err(Error::Io),
        Ok(_) => std::fs::remove_file(path).map_err(Error::Io),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::Io(e)),
    }
}

/// Recursively find all `.git` entries under `dir`.
///
/// Symlinks are never followed, as nixpkgs' `find` does not follow them:
/// a committed symlink pointing out of the checkout must not lead to
/// `.git` directories elsewhere on the machine, and a symlink loop must
/// not recurse.
fn find_dot_git_entries(dir: &Path) -> Result<Vec<DotGit>> {
    let mut entries = Vec::new();
    visit_dirs(dir, &mut entries)?;
    Ok(entries)
}

/// Recursive directory visitor that collects entries named `.git`.
fn visit_dirs(dir: &Path, result: &mut Vec<DotGit>) -> Result<()> {
    for entry in std::fs::read_dir(dir).map_err(Error::Io)? {
        let entry = entry.map_err(Error::Io)?;
        // `DirEntry::file_type` does not follow symlinks.
        let is_dir = entry.file_type().map_err(Error::Io)?.is_dir();
        let path = entry.path();
        if entry.file_name() == ".git" {
            result.push(if is_dir {
                DotGit::Dir(path)
            } else {
                DotGit::File(path)
            });
        } else if is_dir {
            visit_dirs(&path, result)?;
        }
    }
    Ok(())
}

/// Remove all `.git` entries under `dir`; a symlink is removed, not its target.
pub fn remove_dot_git_dirs(dir: &Path) -> Result<()> {
    for entry in find_dot_git_entries(dir)? {
        remove_if_present(entry.path())?;
    }
    Ok(())
}
