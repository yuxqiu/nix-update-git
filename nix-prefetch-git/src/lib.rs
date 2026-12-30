//! Pure-Rust reimplementation of `nix-prefetch-git`.
//!
//! Clones a git repository, makes the checkout deterministic, and
//! computes the NAR SHA-256 hash. This replaces the shell-based
//! `nix-prefetch-git` from nixpkgs, removing the dependency on
//! `nix-prefetch-git`, `nix-hash`, and `nix-store`.
//!
//! # Example
//!
//! ```no_run
//! use nix_prefetch_git::{PrefetchArgs, prefetch};
//!
//! let args = PrefetchArgs {
//!     url: "https://github.com/owner/repo".to_string(),
//!     rev: "abc123def456".to_string(),
//!     fetch_submodules: true,
//!     deep_clone: false,
//!     leave_dot_git: None,
//!     fetch_lfs: false,
//!     branch_name: None,
//!     root_dir: None,
//!     sparse_checkout: vec![],
//!     non_cone_mode: false,
//! };
//!
//! let result = prefetch(&args).unwrap();
//! println!("SRI hash: {}", result.hash.sri);
//! println!("Nix-base32 hash: {}", result.hash.nix32);
//! println!("Resolved rev: {}", result.rev);
//! ```

mod dot_git;
mod git;
pub mod nar;

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tempfile::TempDir;

use dot_git::{make_deterministic_repos, remove_dot_git_dirs};
pub use git::LOCAL_GIT_ENV;
use git::{ensure_git_available, git, git_command, git_output, git_quiet};

pub use nar::NarHash;

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

/// Errors that can occur during git prefetching.
#[derive(Debug)]
pub enum Error {
    /// The `git` command was not found on `$PATH` or `git --version`
    /// returned a non-zero exit code.
    GitUnavailable(std::io::Error),
    /// An argument git would read as an option: it starts with `-`.
    OptionLike {
        /// The argument (`"url"`, `"rev"`, `"branch_name"`).
        name: &'static str,
        /// Its value.
        value: String,
    },
    /// A `root_dir` that is absolute or climbs out of the checkout.
    RootDirOutsideCheckout(String),
    /// A `root_dir` that nixpkgs' `mv "$tmpClone/$rootDir" "$out"` fails to
    /// move: one ending in `.`, or ending in `/` after a symlink.
    RootDirNotMovable(String),
    /// A `.git` file (a submodule's) that does not start with `gitdir: `.
    NotAGitFile(PathBuf),
    /// A git command exited with a non-zero status.
    GitFailed {
        /// The git subcommand that failed (e.g. `"fetch origin"`).
        command: String,
        /// The working directory in which the command was run.
        directory: String,
        /// The standard error output from git.
        stderr: String,
    },
    /// An I/O error occurred.
    Io(std::io::Error),
    /// NAR hash computation failed.
    NarHash {
        /// The path that was being hashed.
        path: String,
        /// The underlying I/O error.
        source: std::io::Error,
    },
    /// Failed to create a temporary directory.
    TempDir(std::io::Error),
    /// Failed to set up git sparse-checkout.
    SparseCheckout(String),
    /// The checkout directory does not exist after cloning.
    CheckoutDir(String),
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NarHash { source, .. } => Some(source),
            Self::GitUnavailable(e) | Self::Io(e) | Self::TempDir(e) => Some(e),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitUnavailable(e) => write!(f, "git is not available: {e}"),
            Self::OptionLike { name, value } => {
                write!(
                    f,
                    "{name} {value:?} starts with `-`, so git would read it as an option"
                )
            }
            Self::RootDirOutsideCheckout(dir) => {
                write!(f, "rootDir {dir:?} is outside the checkout")
            }
            Self::NotAGitFile(path) => {
                write!(
                    f,
                    "{} is a .git file without a gitdir: line",
                    path.display()
                )
            }
            Self::RootDirNotMovable(dir) => {
                write!(
                    f,
                    "rootDir {dir:?} names a path that nixpkgs' mv cannot move"
                )
            }
            Self::GitFailed {
                command,
                directory,
                stderr,
            } => write!(f, "git {command} failed in {directory}: {stderr}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::NarHash { path, source } => {
                write!(f, "failed to compute NAR hash for {path}: {source}")
            }
            Self::TempDir(e) => write!(f, "failed to create temporary directory: {e}"),
            Self::SparseCheckout(msg) => write!(f, "sparse checkout failed: {msg}"),
            Self::CheckoutDir(path) => {
                write!(f, "checkout directory does not exist: {path}")
            }
        }
    }
}

/// A convenience alias for `std::result::Result<T, Error>`.
pub type Result<T> = std::result::Result<T, Error>;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Arguments for prefetching a git repository.
///
/// Mirrors the options accepted by `nix-prefetch-git`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is an independent flag of nixpkgs' nix-prefetch-git (--fetch-submodules, --deepClone, --fetch-lfs, --non-cone-mode)"
)]
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct PrefetchArgs {
    /// The URL of the git repository to fetch.
    pub url: String,
    /// The revision to check out, as nixpkgs' `nix-prefetch-git` reads it:
    /// a commit id (lowercase hex), `HEAD`, a `refs/` path, or a tag name.
    pub rev: String,
    /// Whether to recursively fetch submodules.
    pub fetch_submodules: bool,
    /// Whether to create a deep clone (full history); nixpkgs' default is
    /// `false`. A deep clone implies `--tags` when `leave_dot_git` is also
    /// true.
    pub deep_clone: bool,
    /// Whether to leave the `.git` directories in the checkout. When `None`
    /// (not explicitly set), defaults to the resolved value of `deep_clone`,
    /// matching the nixpkgs `fetchgit` default (`leaveDotGit = deepClone ||
    /// fetchTags`). When `Some(false)`, `.git` is stripped and the checkout
    /// is fully deterministic. When `Some(true)`, `.git` is kept but made
    /// deterministic (repacked, garbage-collected, and stripped of
    /// non-reproducible metadata).
    pub leave_dot_git: Option<bool>,
    /// Whether to fetch Git Large File Storage (LFS) objects; nixpkgs'
    /// default is `false`.
    pub fetch_lfs: bool,
    /// Branch name used for the local checkout. Defaults to `"fetchgit"`.
    pub branch_name: Option<String>,
    /// An optional subdirectory of the repository to use as the top-level
    /// output (instead of the whole repository).
    pub root_dir: Option<String>,
    /// Paths for git sparse-checkout. When non-empty, only these paths
    /// are checked out.
    pub sparse_checkout: Vec<String>,
    /// Whether `sparse_checkout` holds gitignore-style patterns rather than
    /// directories (`git sparse-checkout set --no-cone`), as nixpkgs'
    /// `fetchgit` passes `nonConeMode`.
    pub non_cone_mode: bool,
}

/// Result of prefetching a git repository.
#[derive(Debug, Clone)]
pub struct PrefetchResult {
    /// The NAR hash of the checkout.
    pub hash: NarHash,
    /// The full commit hash that was checked out.
    pub rev: String,
}

// ---------------------------------------------------------------------------
// Implementation
// ---------------------------------------------------------------------------

/// What `nix-prefetch-git` outputs for a repository, in a temporary directory
/// removed with this value.
#[derive(Debug)]
pub struct Checkout {
    _parent: TempDir,
    path: PathBuf,
    /// The full commit hash that was checked out.
    pub rev: String,
}

impl Checkout {
    /// The output.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Prefetch a git repository and compute its NAR hash.
///
/// This is a pure-Rust replacement for `nix-prefetch-git`: a [`checkout`]
/// and the NAR SHA-256 hash of the result.
///
/// # Errors
///
/// Returns an error if [`checkout`] or the NAR hash computation fails.
pub fn prefetch(args: &PrefetchArgs) -> Result<PrefetchResult> {
    let checkout = checkout(args)?;
    Ok(PrefetchResult {
        hash: nar::hash_path(checkout.path())?,
        rev: checkout.rev,
    })
}

/// Clones a git repository into a temporary directory and makes the checkout
/// deterministic.
///
/// # Errors
///
/// Returns an error if:
/// - The `git` command is not available or fails
/// - The repository cannot be cloned or the revision cannot be checked out
pub fn checkout(args: &PrefetchArgs) -> Result<Checkout> {
    validate(args)?;

    // `home` is an empty $HOME so git reads no user-level config.
    let home = TempDir::new().map_err(Error::TempDir)?;
    ensure_git_available(&home)?;
    let checkout_parent = TempDir::new().map_err(Error::TempDir)?;
    let dir = checkout_parent.path().join("clone");
    std::fs::create_dir_all(&dir).map_err(Error::Io)?;

    // nixpkgs' fetchgit: leaveDotGit = deepClone || fetchTags (fetchTags is
    // not supported here).
    let leave_dot_git = args.leave_dot_git.unwrap_or(args.deep_clone);
    let branch = args.branch_name.as_deref().unwrap_or("fetchgit");

    if args.fetch_lfs {
        // As nixpkgs' `clone_user_rev`: the LFS filters go into the empty
        // home's config before the clone, so the checkout and every
        // submodule's fetch the LFS files. `--skip-repo` keeps git-lfs from
        // installing hooks into whatever repository holds `home`.
        git(home.path(), &home, &["lfs", "install", "--skip-repo"])?;
    }
    init_repo(&dir, &home, &args.url)?;
    if !args.sparse_checkout.is_empty() {
        set_sparse_checkout(&dir, &home, &args.sparse_checkout, args.non_cone_mode)?;
    }
    let target = fetch(
        &dir,
        &home,
        &UserRev::of(&args.rev),
        FirstFetch::of(args.deep_clone, leave_dot_git),
    )?;
    check_out(&dir, &home, &target, branch)?;
    // The checked-out branch exists however the revision was fetched.
    let rev = git_output(&dir, &home, &["rev-parse", &format!("refs/heads/{branch}")])?;

    if args.fetch_submodules {
        // nixpkgs' `init_submodules`: shallow unless that would change the
        // kept `.git`, and again in full when the shallow update fails (a
        // server that serves no commit by id but branch and tag tips).
        let update = [
            "submodule",
            "update",
            "--init",
            "--recursive",
            "--checkout",
            "--progress",
        ];
        let shallow = [&update[..], &["--depth=1"]].concat();
        if args.deep_clone || leave_dot_git || !git_quiet(&dir, &home, &shallow) {
            git(&dir, &home, &update)?;
        }
    }

    if leave_dot_git {
        make_deterministic_repos(&dir, &home)?;
    } else {
        remove_dot_git_dirs(&dir)?;
    }

    let path = match &args.root_dir {
        Some(root_dir) => resolve_root_dir(&dir, root_dir)?,
        None => dir,
    };
    Ok(Checkout {
        _parent: checkout_parent,
        path,
        rev,
    })
}

/// An empty repository at `dir` with `url` as `origin`, an identity for
/// `git commit-tree`, and signing off so no commit waits on a prompt.
fn init_repo(dir: &Path, home: &TempDir, url: &str) -> Result<()> {
    git(dir, home, &["init", "--initial-branch=master"])?;
    git(
        dir,
        home,
        &["remote", "add", "--end-of-options", "origin", url],
    )?;
    git(dir, home, &["config", "commit.gpgsign", "false"])?;
    git(dir, home, &["config", "tag.gpgsign", "false"])?;
    git(
        dir,
        home,
        &["config", "user.email", "nix-prefetch-git@localhost"],
    )?;
    git(dir, home, &["config", "user.name", "nix-prefetch-git"])
}

/// Limits the checkout to `paths` (gitignore-style patterns when
/// `non_cone_mode`) and fetches no blobs outside them.
fn set_sparse_checkout(
    dir: &Path,
    home: &TempDir,
    paths: &[String],
    non_cone_mode: bool,
) -> Result<()> {
    git(
        dir,
        home,
        &["config", "remote.origin.partialclonefilter", "blob:none"],
    )?;
    let mut command = git_command(dir, home);
    command.args(["sparse-checkout", "set", "--stdin"]);
    if non_cone_mode {
        command.arg("--no-cone");
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(Error::Io)?;
    {
        let mut stdin = child.stdin.take().ok_or_else(|| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "Failed to open stdin for git sparse-checkout set",
            ))
        })?;
        stdin
            .write_all(paths.join("\n").as_bytes())
            .map_err(Error::Io)?;
    }
    let status = child.wait().map_err(Error::Io)?;
    if !status.success() {
        return Err(Error::SparseCheckout(
            "git sparse-checkout set failed".to_string(),
        ));
    }
    Ok(())
}

/// What a `rev` names, read as nixpkgs' `clone_user_rev` reads it: `HEAD`
/// (also for an empty rev) or a `refs/` path is a ref, lowercase hex a
/// commit (full or abbreviated), and any other name a tag,
/// `refs/tags/<rev>`. A branch is named only as `refs/heads/<branch>`.
#[derive(Debug, PartialEq, Eq)]
enum UserRev {
    Commit(String),
    Ref(String),
}

impl UserRev {
    fn of(rev: &str) -> Self {
        match rev {
            "" | "HEAD" => Self::Ref("HEAD".to_string()),
            _ if rev.starts_with("refs/") => Self::Ref(rev.to_string()),
            _ if rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) => {
                Self::Commit(rev.to_string())
            }
            _ => Self::Ref(format!("refs/tags/{rev}")),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Commit(name) | Self::Ref(name) => name,
        }
    }
}

/// The first fetch of nixpkgs' `checkout_hash` and `checkout_ref`, which
/// falls back to fetching every branch and tag (`--tags`) when it fails.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum FirstFetch {
    /// `--depth=1` of the rev: no deep clone.
    Shallow,
    /// The whole history of the rev only: a deep clone that drops `.git`.
    HistoryOfRev,
    /// Every branch and tag at once: a deep clone that keeps `.git`.
    Everything,
}

impl FirstFetch {
    const fn of(deep_clone: bool, leave_dot_git: bool) -> Self {
        match (deep_clone, leave_dot_git) {
            (false, _) => Self::Shallow,
            (true, false) => Self::HistoryOfRev,
            (true, true) => Self::Everything,
        }
    }
}

/// Fetches `rev` from `origin` and returns what to check out. A fetch
/// naming the rev leaves its commit in `FETCH_HEAD`, the target. After
/// fetching every branch and tag, a commit is already local; a ref may
/// have no local name (`refs/heads/main`, `HEAD`), so it is fetched by name
/// for `FETCH_HEAD`.
fn fetch(dir: &Path, home: &TempDir, rev: &UserRev, first: FirstFetch) -> Result<String> {
    let fetch_rev = |depth: Option<&'static str>| {
        let mut args = vec!["fetch", "--no-tags"];
        args.extend(depth);
        args.extend(["--end-of-options", "origin", rev.name()]);
        args
    };
    let fetched_rev = match first {
        FirstFetch::Shallow => git_quiet(dir, home, &fetch_rev(Some("--depth=1"))),
        FirstFetch::HistoryOfRev => git_quiet(dir, home, &fetch_rev(None)),
        FirstFetch::Everything => false,
    };
    if fetched_rev {
        return fetch_head(dir, home);
    }
    git(dir, home, &["fetch", "--tags", "origin"])?;
    match rev {
        UserRev::Commit(commit) => Ok(commit.clone()),
        UserRev::Ref(_) => {
            git(dir, home, &fetch_rev(None))?;
            fetch_head(dir, home)
        }
    }
}

/// The commit the last fetch left in `FETCH_HEAD`.
fn fetch_head(dir: &Path, home: &TempDir) -> Result<String> {
    git_output(dir, home, &["rev-parse", "FETCH_HEAD"])
}

/// Checks out `target` as `branch`. A tree id (nixpkgs' fetchgit accepts
/// one as `rev`) is first wrapped in a commit. Anything else, including a
/// name `cat-file` cannot resolve, goes to `git checkout`, which reports
/// the error.
fn check_out(dir: &Path, home: &TempDir, target: &str, branch: &str) -> Result<()> {
    let is_tree = git_output(dir, home, &["cat-file", "-t", "--end-of-options", target])
        .is_ok_and(|object_type| object_type == "tree");
    let commit = if is_tree {
        // `commit-tree` takes no `--end-of-options`; `target` is a commit id
        // or the rev `validate` accepted, so it never starts with `-`.
        let message = format!("Commit created from tree hash {target}");
        git_output(dir, home, &["commit-tree", target, "-m", &message])?
    } else {
        target.to_string()
    };
    git(
        dir,
        home,
        &["checkout", "-b", branch, "--end-of-options", &commit],
    )
}

// ---------------------------------------------------------------------------
// Argument checks
// ---------------------------------------------------------------------------

/// Rejects arguments git would read as options and a `root_dir` that is
/// absolute or climbs out with `..` (one that leaves the checkout through
/// a symlink is refused by `resolve_root_dir` once checked out). Every git
/// call also passes `--end-of-options` before these values where git takes
/// it.
fn validate(args: &PrefetchArgs) -> Result<()> {
    let option_like = [
        ("url", Some(args.url.as_str())),
        ("rev", Some(args.rev.as_str())),
        ("branch_name", args.branch_name.as_deref()),
    ];
    for (name, value) in option_like {
        if let Some(value) = value.filter(|v| v.starts_with('-')) {
            return Err(Error::OptionLike {
                name,
                value: value.to_string(),
            });
        }
    }
    if let Some(root_dir) = &args.root_dir {
        let leaves_checkout = Path::new(root_dir).components().any(|c| {
            !matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        });
        if leaves_checkout {
            return Err(Error::RootDirOutsideCheckout(root_dir.clone()));
        }
    }
    Ok(())
}

/// The path to hash for `root_dir`, a path inside the checkout at
/// `clone_dir` that `validate` accepted: what nixpkgs' `nix-prefetch-git`
/// moves to `$out` with `mv "$tmpClone/$rootDir" "$out"`. `mv` follows the
/// symlinks on the way there and moves a symlink at the end itself. GNU
/// `mv` fails on a path whose last component is `.` ("Device or resource
/// busy") and on a symlink named with a trailing `/` ("Not a directory"),
/// so both are refused, as is a symlink followed out of the clone.
fn resolve_root_dir(clone_dir: &Path, root_dir: &str) -> Result<PathBuf> {
    let not_movable = || Error::RootDirNotMovable(root_dir.to_string());
    if root_dir.trim_end_matches('/').rsplit('/').next() == Some(".") {
        return Err(not_movable());
    }
    let clone = clone_dir.canonicalize().map_err(Error::Io)?;
    let path = clone_dir.join(root_dir);
    let not_found = || Error::CheckoutDir(path.display().to_string());

    let last = Path::new(root_dir)
        .file_name()
        .filter(|_| !root_dir.ends_with('/'));
    let followed = match last {
        Some(_) => path.parent().expect("a path with a file name has a parent"),
        None => &path,
    }
    .canonicalize()
    .map_err(|_| not_found())?;
    if !followed.starts_with(&clone) {
        return Err(Error::RootDirOutsideCheckout(root_dir.to_string()));
    }
    let Some(last) = last else {
        let named = clone_dir.join(root_dir.trim_end_matches('/'));
        if named.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
            return Err(not_movable());
        }
        return Ok(followed);
    };
    let resolved = followed.join(last);
    resolved.symlink_metadata().map_err(|_| not_found())?;
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn args() -> PrefetchArgs {
        PrefetchArgs {
            url: "https://example.org/repo".to_string(),
            rev: "v1.0.0".to_string(),
            fetch_submodules: false,
            deep_clone: false,
            leave_dot_git: None,
            fetch_lfs: false,
            branch_name: None,
            root_dir: None,
            sparse_checkout: vec![],
            non_cone_mode: false,
        }
    }

    #[test]
    fn arguments_git_would_read_as_options_are_refused() {
        let cases = [
            PrefetchArgs {
                url: "--upload-pack=touch x".to_string(),
                ..args()
            },
            PrefetchArgs {
                rev: "--upload-pack=touch x".to_string(),
                ..args()
            },
            PrefetchArgs {
                branch_name: Some("--orphan".to_string()),
                ..args()
            },
        ];
        for case in cases {
            assert!(
                matches!(prefetch(&case), Err(Error::OptionLike { .. })),
                "{case:?}"
            );
        }
    }

    #[test]
    fn a_root_dir_outside_the_checkout_is_refused() {
        for root_dir in ["/etc", "../outside", "sub/../../outside"] {
            let case = PrefetchArgs {
                root_dir: Some(root_dir.to_string()),
                ..args()
            };
            assert!(
                matches!(prefetch(&case), Err(Error::RootDirOutsideCheckout(_))),
                "{root_dir}"
            );
        }
    }

    /// Runs git in `dir` with a throwaway identity, no signing and no hooks,
    /// and without a caller's `LOCAL_GIT_ENV` (`cargo test` from a git
    /// hook), and returns its standard output.
    fn run_git(dir: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for name in LOCAL_GIT_ENV {
            command.env_remove(name);
        }
        let output = command
            .current_dir(dir)
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.org",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    #[test]
    fn a_root_dir_through_a_symlink_out_of_the_checkout_is_refused() {
        let outside = TempDir::new().unwrap();
        std::fs::create_dir(outside.path().join("sub")).unwrap();
        std::fs::write(outside.path().join("sub/secret"), "outside").unwrap();
        let repo = TempDir::new().unwrap();
        std::fs::create_dir(repo.path().join("inner")).unwrap();
        std::fs::write(repo.path().join("inner/file"), "inside").unwrap();
        std::os::unix::fs::symlink(outside.path(), repo.path().join("esc")).unwrap();
        run_git(repo.path(), &["init", "--initial-branch=main"]);
        run_git(repo.path(), &["add", "-A"]);
        run_git(repo.path(), &["commit", "-m", "init"]);
        let at = |root_dir: &str| PrefetchArgs {
            url: format!("file://{}", repo.path().display()),
            rev: "refs/heads/main".to_string(),
            fetch_submodules: false,
            root_dir: Some(root_dir.to_string()),
            ..args()
        };
        let inside = prefetch(&at("inner"));
        assert!(inside.is_ok(), "{inside:?}");
        for root_dir in ["esc/", "esc/sub", "esc/sub/"] {
            let result = prefetch(&at(root_dir));
            assert!(
                matches!(result, Err(Error::RootDirOutsideCheckout(_))),
                "{root_dir}: {result:?}"
            );
        }
    }

    #[test]
    fn a_root_dir_naming_a_symlink_hashes_the_symlink() {
        let repo = TempDir::new().unwrap();
        std::fs::create_dir(repo.path().join("real")).unwrap();
        std::fs::write(repo.path().join("real/file"), "x").unwrap();
        std::os::unix::fs::symlink("real", repo.path().join("link")).unwrap();
        run_git(repo.path(), &["init", "--initial-branch=main"]);
        run_git(repo.path(), &["add", "-A"]);
        run_git(repo.path(), &["commit", "-m", "init"]);
        let result = prefetch(&PrefetchArgs {
            url: format!("file://{}", repo.path().display()),
            rev: "refs/heads/main".to_string(),
            fetch_submodules: false,
            root_dir: Some("link".to_string()),
            sparse_checkout: vec!["link".to_string(), "real".to_string()],
            non_cone_mode: true,
            ..args()
        })
        .unwrap();
        let link = TempDir::new().unwrap();
        std::os::unix::fs::symlink("real", link.path().join("link")).unwrap();
        let expected = nar::hash_path(&link.path().join("link")).unwrap();
        assert_eq!(result.hash, expected);
    }

    #[test]
    fn a_root_dir_that_mv_cannot_move_is_refused() {
        let repo = TempDir::new().unwrap();
        std::fs::create_dir(repo.path().join("real")).unwrap();
        std::fs::write(repo.path().join("real/file"), "x").unwrap();
        std::os::unix::fs::symlink("real", repo.path().join("link")).unwrap();
        run_git(repo.path(), &["init", "--initial-branch=main"]);
        run_git(repo.path(), &["add", "-A"]);
        run_git(repo.path(), &["commit", "-m", "init"]);
        let at = |root_dir: &str| PrefetchArgs {
            url: format!("file://{}", repo.path().display()),
            rev: "refs/heads/main".to_string(),
            fetch_submodules: false,
            root_dir: Some(root_dir.to_string()),
            sparse_checkout: vec!["link".to_string(), "real".to_string()],
            non_cone_mode: true,
            ..args()
        };
        let accepted = prefetch(&at("real/"));
        assert!(accepted.is_ok(), "{accepted:?}");
        for root_dir in ["link/", "real/.", "link/.", "real/./", "."] {
            let result = prefetch(&at(root_dir));
            assert!(
                matches!(result, Err(Error::RootDirNotMovable(_))),
                "{root_dir}: {result:?}"
            );
        }
    }

    /// A repo whose tree holds `link`, a symlink to `target`, and `loop`, a
    /// symlink to its own directory.
    fn repo_with_symlinks(target: &Path) -> TempDir {
        let repo = TempDir::new().unwrap();
        std::fs::write(repo.path().join("file"), "x").unwrap();
        std::os::unix::fs::symlink(target, repo.path().join("link")).unwrap();
        std::os::unix::fs::symlink(".", repo.path().join("loop")).unwrap();
        run_git(repo.path(), &["init", "--initial-branch=main"]);
        run_git(repo.path(), &["add", "-A"]);
        run_git(repo.path(), &["commit", "-m", "init"]);
        repo
    }

    #[test]
    fn symlinks_in_the_checkout_are_not_followed_to_git_directories() {
        let victim = TempDir::new().unwrap();
        run_git(victim.path(), &["init", "--initial-branch=main"]);
        std::fs::create_dir_all(victim.path().join(".git/logs")).unwrap();
        let repo = repo_with_symlinks(victim.path());
        for leave_dot_git in [false, true] {
            let result = prefetch(&PrefetchArgs {
                url: format!("file://{}", repo.path().display()),
                rev: "refs/heads/main".to_string(),
                fetch_submodules: false,
                leave_dot_git: Some(leave_dot_git),
                ..args()
            });
            assert!(result.is_ok(), "leave_dot_git={leave_dot_git}: {result:?}");
            assert!(
                victim.path().join(".git/logs").is_dir(),
                "leave_dot_git={leave_dot_git} changed the victim's .git"
            );
        }
    }

    #[test]
    fn a_deep_clone_checks_out_names_without_a_local_ref() {
        let repo = TempDir::new().unwrap();
        std::fs::write(repo.path().join("file"), "x").unwrap();
        run_git(repo.path(), &["init", "--initial-branch=main"]);
        run_git(repo.path(), &["add", "-A"]);
        run_git(repo.path(), &["commit", "-m", "init"]);
        run_git(repo.path(), &["tag", "v1.0"]);
        let url = format!("file://{}", repo.path().display());
        for leave_dot_git in [false, true] {
            let mut revs = Vec::new();
            for rev in ["v1.0", "refs/tags/v1.0", "refs/heads/main", "HEAD"] {
                let result = prefetch(&PrefetchArgs {
                    url: url.clone(),
                    rev: rev.to_string(),
                    fetch_submodules: false,
                    deep_clone: true,
                    leave_dot_git: Some(leave_dot_git),
                    ..args()
                });
                let result =
                    result.unwrap_or_else(|e| panic!("{rev}, leave_dot_git={leave_dot_git}: {e}"));
                revs.push(result.rev);
            }
            revs.dedup();
            assert_eq!(revs.len(), 1, "leave_dot_git={leave_dot_git}: {revs:?}");
        }
    }

    #[test]
    fn a_rev_is_read_as_nixpkgs_clone_user_rev_reads_it() {
        let commit = |rev: &str| UserRev::Commit(rev.to_string());
        let reference = |rev: &str| UserRev::Ref(rev.to_string());
        assert_eq!(UserRev::of(""), reference("HEAD"));
        assert_eq!(UserRev::of("HEAD"), reference("HEAD"));
        assert_eq!(UserRev::of("refs/heads/main"), reference("refs/heads/main"));
        assert_eq!(UserRev::of("refs/tags/v1"), reference("refs/tags/v1"));
        assert_eq!(UserRev::of("1979a73"), commit("1979a73"));
        assert_eq!(UserRev::of(&"a".repeat(40)), commit(&"a".repeat(40)));
        assert_eq!(UserRev::of("v1.0"), reference("refs/tags/v1.0"));
        assert_eq!(UserRev::of("main"), reference("refs/tags/main"));
        assert_eq!(UserRev::of("ABC123"), reference("refs/tags/ABC123"));
    }

    #[test]
    fn the_first_fetch_follows_deep_clone_and_leave_dot_git() {
        assert_eq!(FirstFetch::of(false, false), FirstFetch::Shallow);
        assert_eq!(FirstFetch::of(false, true), FirstFetch::Shallow);
        assert_eq!(FirstFetch::of(true, false), FirstFetch::HistoryOfRev);
        assert_eq!(FirstFetch::of(true, true), FirstFetch::Everything);
    }

    #[test]
    fn a_bare_branch_name_is_read_as_a_tag_and_fails() {
        let repo = TempDir::new().unwrap();
        std::fs::write(repo.path().join("file"), "x").unwrap();
        run_git(repo.path(), &["init", "--initial-branch=main"]);
        run_git(repo.path(), &["add", "-A"]);
        run_git(repo.path(), &["commit", "-m", "init"]);
        let result = prefetch(&PrefetchArgs {
            url: format!("file://{}", repo.path().display()),
            rev: "main".to_string(),
            fetch_submodules: false,
            ..args()
        });
        assert!(
            matches!(&result, Err(Error::GitFailed { stderr, .. }) if stderr.contains("refs/tags/main")),
            "{result:?}"
        );
    }

    #[test]
    fn a_deep_clone_of_an_abbreviated_commit_falls_back_to_fetching_everything() {
        let repo = TempDir::new().unwrap();
        std::fs::write(repo.path().join("file"), "x").unwrap();
        run_git(repo.path(), &["init", "--initial-branch=main"]);
        run_git(repo.path(), &["add", "-A"]);
        run_git(repo.path(), &["commit", "-m", "init"]);
        let full = run_git(repo.path(), &["rev-parse", "HEAD"]);
        let full = full.trim();
        let result = prefetch(&PrefetchArgs {
            url: format!("file://{}", repo.path().display()),
            rev: full[..7].to_string(),
            fetch_submodules: false,
            deep_clone: true,
            leave_dot_git: Some(false),
            ..args()
        })
        .unwrap();
        assert_eq!(result.rev, full);
    }
}
