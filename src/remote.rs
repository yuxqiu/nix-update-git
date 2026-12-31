//! Everything a run asks of the network.
//!
//! A run asks for the refs of a repository, and for the hash of a source or
//! of its dependencies. Rules get a [`Remote`] and decide from its answers,
//! so tests can give recorded answers instead of the network's.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result, anyhow};
use nix_prefetch_git::{LOCAL_GIT_ENV, NarHash, PrefetchArgs, nar::hash_path};
use tempfile::TempDir;

use crate::utils::dependencies::{cargo_deps_hash, npm_deps_hash};
use crate::utils::{PatchHasher, PatchOptions, TarballRoot, UnpackedTarball, VersionDetector};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefKind {
    Tag,
    Branch,
}

impl RefKind {
    /// The namespace a full ref of this kind starts with (`git help
    /// glossary`): `refs/tags/` or `refs/heads/`.
    #[must_use]
    pub const fn namespace(self) -> &'static str {
        match self {
            Self::Tag => "refs/tags/",
            Self::Branch => "refs/heads/",
        }
    }
}

/// The tag or other ref `written` names, without `refs/tags/`.
#[must_use]
pub fn without_tag_namespace(written: &str) -> &str {
    written
        .strip_prefix(RefKind::Tag.namespace())
        .unwrap_or(written)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GitRef {
    pub kind: RefKind,
    pub name: String,
    pub sha: String,
}

/// The ref a source moves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewRef {
    /// A tag, by name.
    Tag(String),
    /// A commit, by SHA.
    Commit(String),
}

impl NewRef {
    /// The tag's name or the commit's SHA, as a source writes it.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Tag(name) | Self::Commit(name) => name,
        }
    }
}

/// What a ref is written around the version: `v` and `-linux` for
/// `"v${version}-linux"`. Nothing (the default) for a ref that is not built
/// from a version, or is the version itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefTemplate {
    pub prefix: String,
    pub suffix: String,
}

impl RefTemplate {
    /// The ref written when the version is `version`.
    #[must_use]
    pub fn ref_for(&self, version: &str) -> String {
        format!("{}{version}{}", self.prefix, self.suffix)
    }

    /// The version for which the ref is `written`, a tag's name (also where
    /// the prefix starts with `refs/tags/`), or `None` when no version gives
    /// it.
    #[must_use]
    pub fn version_in<'a>(&self, written: &'a str) -> Option<&'a str> {
        written
            .strip_prefix(&self.prefix)
            .or_else(|| written.strip_prefix(without_tag_namespace(&self.prefix)))?
            .strip_suffix(&self.suffix)
            .filter(|version| !version.is_empty())
    }
}

impl fmt::Display for RefTemplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.ref_for("${version}"))
    }
}

/// A tag a [`RefTemplate`] can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionTag<'a> {
    /// The version for which the ref names the tag.
    pub version: &'a str,
    pub name: &'a str,
    pub sha: &'a str,
}

/// The tags and branches of one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refs(Vec<GitRef>);

impl Refs {
    #[must_use]
    pub const fn new(refs: Vec<GitRef>) -> Self {
        Self(refs)
    }

    /// Parses the output of `git ls-remote --tags --heads`. A line naming
    /// anything but a tag or a branch is left out. An annotated tag has a
    /// second line, `<tag>^{}`, with the commit it points to (`git help
    /// ls-remote`), which is the one kept.
    #[must_use]
    pub fn parse_ls_remote(output: &str) -> Self {
        let mut refs: Vec<GitRef> = Vec::new();
        for line in output.lines() {
            let Some((sha, full_ref)) = line.split_once('\t') else {
                continue;
            };
            if let (Some(tag), Some(last)) = (full_ref.strip_suffix("^{}"), refs.last_mut())
                && tag.strip_prefix(last.kind.namespace()) == Some(last.name.as_str())
            {
                last.sha = sha.to_string();
                continue;
            }
            let named = [RefKind::Tag, RefKind::Branch]
                .into_iter()
                .find_map(|kind| Some((kind, full_ref.strip_prefix(kind.namespace())?)));
            if let Some((kind, name)) = named {
                refs.push(GitRef {
                    kind,
                    name: name.to_string(),
                    sha: sha.to_string(),
                });
            }
        }
        Self(refs)
    }

    #[must_use]
    pub fn all(&self) -> &[GitRef] {
        &self.0
    }

    /// `(name, sha)` of every tag.
    pub fn tags(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .filter(|r| r.kind == RefKind::Tag)
            .map(|r| (r.name.as_str(), r.sha.as_str()))
    }

    /// The tags a ref written as `template` can name.
    pub fn version_tags(&self, template: &RefTemplate) -> impl Iterator<Item = VersionTag<'_>> {
        self.tags().filter_map(|(name, sha)| {
            let version = template.version_in(name)?;
            Some(VersionTag { version, name, sha })
        })
    }

    /// The tag a ref written as `template` moves to from the version
    /// `current` ([`VersionDetector::newer_matching`]). Every rule asks for an
    /// update this way.
    #[must_use]
    pub fn newer_tag(&self, current: &str, template: &RefTemplate) -> Option<VersionTag<'_>> {
        let tags: Vec<VersionTag> = self.version_tags(template).collect();
        let versions: Vec<&str> = tags.iter().map(|tag| tag.version).collect();
        let newest = VersionDetector::newer_matching(&versions, current)?;
        tags.into_iter().find(|tag| tag.version == newest)
    }

    #[must_use]
    pub fn tag_sha(&self, tag: &str) -> Option<&str> {
        self.find(RefKind::Tag, tag)
    }

    /// The tag a source at `written`, with or without `refs/tags/`, is at;
    /// `None` for a commit, a branch or a tag the repository does not have.
    #[must_use]
    pub fn tag_at<'a>(&self, written: &'a str) -> Option<&'a str> {
        let name = without_tag_namespace(written);
        self.tag_sha(name).map(|_| name)
    }

    #[must_use]
    pub fn branch_sha(&self, branch: &str) -> Option<&str> {
        self.find(RefKind::Branch, branch)
    }

    fn find(&self, kind: RefKind, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|r| r.kind == kind && r.name == name)
            .map(|r| r.sha.as_str())
    }
}

/// What a hash is asked of. Serialized with its kind in `kind`
/// (`git`, `tarball`, `patch`, `dependencies`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum HashRequest {
    /// A patch, normalized as nixpkgs' `fetchpatch` does.
    Patch { url: String, options: PatchOptions },
    /// The dependencies a lockfile in the source `src` names.
    Dependencies { src: SourceTree, lockfile: Lockfile },
    /// A source itself, serialized as the [`SourceTree`] it is.
    #[serde(untagged)]
    Source(SourceTree),
}

/// A source that unpacks to a directory.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SourceTree {
    /// A git checkout, as `nix-prefetch-git` makes it.
    Git(PrefetchArgs),
    /// The unpacked contents of a tarball, from the root `root` says.
    Tarball { url: String, root: TarballRoot },
}

/// A lockfile in a source.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Lockfile {
    /// Its directory in the source, `""` for the top.
    pub dir: String,
    pub kind: LockfileKind,
}

/// Whose lockfile it is, and so what is fetched for it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LockfileKind {
    /// nixpkgs' `fetchCargoVendor`.
    Cargo,
    /// nixpkgs' `fetchNpmDeps`.
    Npm(prefetch_npm_deps::Options),
}

/// The source as a person reads it.
impl fmt::Display for HashRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Patch { url, .. } => f.write_str(url),
            Self::Dependencies { src, .. } => write!(f, "the dependencies of {src}"),
            Self::Source(src) => write!(f, "{src}"),
        }
    }
}

/// The URL, and the rev of a git checkout.
impl fmt::Display for SourceTree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Git(args) => write!(f, "{} @ {}", args.url, args.rev),
            Self::Tarball { url, .. } => f.write_str(url),
        }
    }
}

impl SourceTree {
    /// Fetches the source and gives `read` the directory it unpacks to,
    /// which is removed afterwards.
    fn fetch<T>(&self, read: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
        match self {
            Self::Git(args) => read(nix_prefetch_git::checkout(args)?.path()),
            Self::Tarball { url, root } => read(UnpackedTarball::download(url, *root)?.path()),
        }
    }
}

pub trait Remote: Sync {
    /// The tags and branches of the repository at `url`.
    ///
    /// # Errors
    ///
    /// Returns an error if the repository cannot be listed.
    fn refs(&self, url: &str) -> Result<Arc<Refs>>;

    /// The NAR hash of what `request` names.
    ///
    /// # Errors
    ///
    /// Returns an error if the source cannot be fetched or hashed.
    fn hash(&self, request: &HashRequest) -> Result<NarHash>;
}

/// Answers once per question in a run, so a repository named by several
/// sources is listed once and every source sees the same refs. Errors are
/// kept as their message, since `anyhow::Error` cannot be cloned.
type Answers<K, V> = Mutex<HashMap<K, Arc<OnceLock<Result<V, String>>>>>;

fn answer_once<K, V>(answers: &Answers<K, V>, key: &K, ask: impl FnOnce() -> Result<V>) -> Result<V>
where
    K: Clone + Eq + std::hash::Hash,
    V: Clone,
{
    let cell = Arc::clone(
        answers
            .lock()
            .expect("answers lock")
            .entry(key.clone())
            .or_default(),
    );
    cell.get_or_init(|| ask().map_err(|e| format!("{e:#}")))
        .clone()
        .map_err(|e| anyhow!(e))
}

/// The network: `git ls-remote`, `nix-prefetch-git` and downloads.
#[derive(Default)]
pub struct LiveRemote {
    refs: Answers<String, Arc<Refs>>,
    hashes: Answers<HashRequest, NarHash>,
}

impl Remote for LiveRemote {
    fn refs(&self, url: &str) -> Result<Arc<Refs>> {
        answer_once(&self.refs, &url.to_string(), || {
            // `--` ends the options; a URL starting with `-` is refused outright.
            anyhow::ensure!(
                !url.starts_with('-'),
                "URL {url:?} starts with `-`, so git would read it as an option"
            );
            let outside = TempDir::new()
                .context("could not create an empty directory to run git ls-remote in")?;
            let output = ls_remote_command(&outside, url)
                .output()
                .with_context(|| format!("could not run git ls-remote for {url}"))?;
            if !output.status.success() {
                anyhow::bail!(
                    "git ls-remote failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                );
            }
            Ok(Arc::new(Refs::parse_ls_remote(&String::from_utf8_lossy(
                &output.stdout,
            ))))
        })
    }

    fn hash(&self, request: &HashRequest) -> Result<NarHash> {
        answer_once(&self.hashes, request, || match request {
            HashRequest::Patch { url, options } => PatchHasher::hash_patch_url(url, options),
            HashRequest::Source(src) => src.fetch(|path| Ok(hash_path(path)?)),
            HashRequest::Dependencies { src, lockfile } => src.fetch(|path| {
                // Also answers the hash of `src` itself, so a source asked
                // for after its dependencies is fetched once.
                answer_once(&self.hashes, &HashRequest::Source(src.clone()), || {
                    Ok(hash_path(path)?)
                })?;
                match &lockfile.kind {
                    LockfileKind::Cargo => cargo_deps_hash(path, &lockfile.dir),
                    LockfileKind::Npm(options) => npm_deps_hash(path, &lockfile.dir, options),
                }
            }),
        })
    }
}

/// `git ls-remote` of the repository at `url`, with the user's git
/// configuration (`insteadOf`, credential helpers, `~/.netrc`), as Nix
/// fetches flake inputs and `builtins.fetchGit` sources, whose refs are
/// listed here and never hashed by `nix_prefetch_git`. It runs outside any
/// repository: in the empty directory `outside`, without
/// `nix_prefetch_git::LOCAL_GIT_ENV` (a git hook's `GIT_DIR`) and with git's
/// search for a repository stopped above `outside`
/// (`GIT_CEILING_DIRECTORIES`, for a `TMPDIR` inside a repository), so no
/// repository's config applies. It never asks for credentials
/// (`GIT_TERMINAL_PROMPT=0`): a repository the configuration gives no
/// access to fails instead of waiting at a prompt. `--` ends the options.
fn ls_remote_command(outside: &TempDir, url: &str) -> Command {
    let mut command = Command::new("git");
    for name in LOCAL_GIT_ENV {
        command.env_remove(name);
    }
    command
        .current_dir(outside.path())
        .env(
            "GIT_CEILING_DIRECTORIES",
            outside.path().parent().unwrap_or_else(|| outside.path()),
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["ls-remote", "--tags", "--heads", "--", url]);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ls_remote_keeps_the_user_config_outside_any_repository() {
        let outside = TempDir::new().unwrap();
        let command = ls_remote_command(&outside, "https://example.org/r");
        let env = |key: &str| {
            command
                .get_envs()
                .find(|(k, _)| **k == *key)
                .and_then(|(_, v)| v)
                .and_then(|v| v.to_str())
        };
        assert_eq!(env("GIT_TERMINAL_PROMPT"), Some("0"));
        assert_eq!(
            env("GIT_CEILING_DIRECTORIES"),
            outside.path().parent().and_then(|p| p.to_str())
        );
        let set = |key: &str| command.get_envs().any(|(k, _)| *k == *key);
        assert!(!set("HOME") && !set("XDG_CONFIG_HOME") && !set("GIT_CONFIG_GLOBAL"));
        let removed = |key: &str| command.get_envs().any(|(k, v)| *k == *key && v.is_none());
        assert!(removed("GIT_DIR") && removed("GIT_INDEX_FILE"));
        assert_eq!(command.get_current_dir(), Some(outside.path()));
    }

    const LS_REMOTE: &str = "\
1111111111111111111111111111111111111111\trefs/heads/main
2222222222222222222222222222222222222222\trefs/tags/v1.0.0
3333333333333333333333333333333333333333\trefs/tags/v1.10.0
4444444444444444444444444444444444444444\trefs/tags/v1.9.0
5555555555555555555555555555555555555555\trefs/pull/1/head
";

    #[test]
    fn parse_keeps_tags_and_branches_only() {
        let refs = Refs::parse_ls_remote(LS_REMOTE);
        assert_eq!(refs.all().len(), 4);
        assert_eq!(
            refs.branch_sha("main"),
            Some("1111111111111111111111111111111111111111")
        );
        assert_eq!(
            refs.tag_sha("v1.0.0"),
            Some("2222222222222222222222222222222222222222")
        );
        assert_eq!(refs.tag_sha("main"), None);
    }

    #[test]
    fn an_annotated_tag_has_the_commit_it_points_to() {
        let refs = Refs::parse_ls_remote(
            "aaaa\trefs/tags/v1\nbbbb\trefs/tags/v1^{}\ncccc\trefs/tags/v2\n",
        );
        assert_eq!(refs.all().len(), 2);
        assert_eq!(refs.tag_sha("v1"), Some("bbbb"));
        assert_eq!(refs.tag_sha("v2"), Some("cccc"));
    }

    #[test]
    fn newer_tag_orders_by_version() {
        let refs = Refs::parse_ls_remote(LS_REMOTE);
        let newer = |refs: &Refs, current: &str| {
            refs.newer_tag(current, &RefTemplate::default())
                .map(|tag| tag.name.to_string())
        };
        assert_eq!(newer(&refs, "v1.0.0").as_deref(), Some("v1.10.0"));
        assert_eq!(newer(&refs, "v1.10.0"), None);
        assert_eq!(newer(&refs, "v2.0.0"), None);
        assert_eq!(newer(&Refs::new(vec![]), "v1.0.0"), None);
    }

    #[test]
    fn a_template_reads_the_version_of_the_refs_it_can_name() {
        let template = |prefix: &str, suffix: &str| RefTemplate {
            prefix: prefix.to_string(),
            suffix: suffix.to_string(),
        };
        for (template, written, version) in [
            (template("v", "-linux"), "v1.0-linux", Some("1.0")),
            (template("v", "-linux"), "v1.0", None),
            (template("v", "-linux"), "v-linux", None),
            (template("refs/tags/v", ""), "v1.0", Some("1.0")),
            (template("refs/tags/v", ""), "refs/tags/v1.0", Some("1.0")),
            (template("", ""), "refs/tags/v1.0", Some("refs/tags/v1.0")),
        ] {
            assert_eq!(template.version_in(written), version, "{written}");
        }
    }

    #[test]
    fn a_question_is_asked_once() {
        let answers: Answers<String, u32> = Mutex::default();
        let mut asked = 0;
        for _ in 0..2 {
            let answer = answer_once(&answers, &"q".to_string(), || {
                asked += 1;
                Err(anyhow!("unreachable host"))
            });
            assert_eq!(answer.unwrap_err().to_string(), "unreachable host");
        }
        assert_eq!(asked, 1);
    }
}
