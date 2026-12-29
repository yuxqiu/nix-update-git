//! Registry of git hosting forges (GitHub, GitLab, Gitea-likes, `SourceHut`,
//! Bitbucket, `RepoOrCz`, Gitiles).
//!
//! Each forge is one small `Forge` impl registered in `FORGES`. Adding a new
//! forge means adding one file and one line here — the rules dispatch
//! through this trait generically. A forge whose commit, compare and archive
//! web URLs `fetchpatch` and `fetchTarball` name also implements `WebForge`
//! (`web_url.rs`, registered in `WEB_FORGES`).
//!
//! The rule for what's a forge: does the nixpkgs fetcher function name
//! follow the `fetchFrom<Name>` convention (`fetchFromGitHub`,
//! `fetchFromGitiles`, ...)? If so, it's a `Forge`. `fetchgit`,
//! `builtins.fetchGit`, `fetchpatch`, and `fetchTarball` don't, and stay as
//! plain `FetcherKind` variants instead — this is nixpkgs' own naming
//! convention for host-specific vs. generic fetchers, not something
//! invented here.

mod bitbucket;
mod codeberg;
mod forgejo;
mod gitea;
mod github;
mod gitiles;
mod gitlab;
mod repoorcz;
mod sourcehut;
pub mod web_url;

use crate::parser::{AttrError, ParsedAttrs};
use crate::remote::RefKind;
pub use web_url::{ArchiveRef, WebForge, WebRef, WebShape, WebUrl};

/// A git hosting forge reachable through a `fetchFrom<Name>` nixpkgs
/// fetcher.
pub trait Forge: Sync {
    /// The nixpkgs fetcher function name this forge is invoked through,
    /// e.g. `"fetchFromGitHub"`.
    fn nixpkgs_fn_name(&self) -> &'static str;

    /// The attributes for which this forge's nixpkgs
    /// fetcher takes `null` as its default, itself or by passing them on to
    /// `fetchgit`. Each forge cites its nixpkgs fetcher.
    fn nullable_keys(&self) -> &'static [&'static str];

    /// Whether a call with attributes `parsed` fetches a git repository. A
    /// call that does not is not a source this tool updates, like a call of
    /// a fetcher it does not know.
    ///
    /// # Errors
    ///
    /// When the attribute that tells cannot be read.
    fn fetches_git(&self, _parsed: &ParsedAttrs) -> Result<bool, AttrError> {
        Ok(true)
    }

    /// The repository a call with attributes `parsed` names, built from its
    /// location attributes as nixpkgs builds it.
    ///
    /// # Errors
    ///
    /// When a location attribute the URL needs is unset or not a string
    /// (`AttrError::NotLiteral` when it needs evaluation).
    fn repo(&self, parsed: &ParsedAttrs) -> Result<Repo, AttrError>;

    /// The URL of the archive `fetchzip` downloads of a repository whose
    /// [`Repo::archive_base`] is `base`, at `rev`, as nixpkgs builds it.
    fn archive_url(&self, base: &str, rev: ArchiveRev<'_>) -> String;

    /// How this forge's nixpkgs fetcher chooses between downloading the
    /// archive and checking the repository out. Each forge cites its
    /// nixpkgs fetcher.
    fn download_rule(&self) -> &'static DownloadRule;
}

/// Where a git fetcher's repository is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// The URL `git ls-remote` and `nix-prefetch-git` read it from.
    pub git_url: String,
    /// What the forge's archive URL is built on: `git_url`, except for
    /// GitLab, whose archive is served by its API.
    pub archive_base: String,
}

impl Repo {
    /// The repository at `git_url`, archived under the same URL.
    #[must_use]
    pub fn at(git_url: String) -> Self {
        Self {
            archive_base: git_url.clone(),
            git_url,
        }
    }

    /// How the diff shows the repository: its URL without the scheme.
    #[must_use]
    pub fn display_target(&self) -> String {
        strip_url_scheme(&self.git_url).to_string()
    }
}

/// The ref an archive is downloaded at, and the attribute that names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveRev<'a> {
    Tag(&'a str),
    Rev(&'a str),
}

impl<'a> ArchiveRev<'a> {
    /// The ref as nixpkgs' `getRevWithTag` gives it: `refs/tags/<tag>` for a
    /// tag, else the rev (`pkgs/build-support/fetchgit/default.nix`).
    #[must_use]
    pub fn with_tag_ref(self) -> String {
        match self {
            Self::Tag(tag) => format!("{}{tag}", RefKind::Tag.namespace()),
            Self::Rev(rev) => rev.to_string(),
        }
    }

    /// The tag or rev itself.
    #[must_use]
    pub const fn name(self) -> &'a str {
        match self {
            Self::Tag(name) | Self::Rev(name) => name,
        }
    }
}

/// An attribute that can make a forge fetcher check the repository out
/// instead of downloading the forge's archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutSelector {
    ForceFetchGit,
    FetchSubmodules,
    LeaveDotGit,
    DeepClone,
    FetchLfs,
    /// A non-empty `rootDir`.
    RootDir,
    /// A non-empty `sparseCheckout`.
    SparseCheckout,
    /// A non-empty `postCheckout`.
    PostCheckout,
}

impl CheckoutSelector {
    /// The attribute this selector reads.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::ForceFetchGit => "forceFetchGit",
            Self::FetchSubmodules => "fetchSubmodules",
            Self::LeaveDotGit => "leaveDotGit",
            Self::DeepClone => "deepClone",
            Self::FetchLfs => "fetchLFS",
            Self::RootDir => "rootDir",
            Self::PostCheckout => "postCheckout",
            Self::SparseCheckout => "sparseCheckout",
        }
    }

    /// Whether the call sets this attribute to other than its default.
    ///
    /// # Errors
    ///
    /// When the attribute cannot be read.
    pub fn is_set(self, parsed: &ParsedAttrs) -> Result<bool, AttrError> {
        let key = self.key();
        Ok(match self {
            Self::ForceFetchGit
            | Self::FetchSubmodules
            | Self::LeaveDotGit
            | Self::DeepClone
            | Self::FetchLfs => parsed.bool(key)? == Some(true),
            Self::RootDir | Self::PostCheckout => {
                parsed.string(key)?.is_some_and(|value| !value.is_empty())
            }
            Self::SparseCheckout => parsed
                .string_list(key)?
                .is_some_and(|dirs| !dirs.is_empty()),
        })
    }
}

/// How a forge's nixpkgs fetcher downloads: `fetchzip` on its archive, or
/// `fetchgit` when the call sets an attribute that selects a checkout.
#[derive(Debug)]
pub struct DownloadRule {
    /// The `stripRoot` `fetchzip` unpacks the archive with when the call
    /// sets none.
    pub strip_root: bool,
    /// The attributes the fetcher replaces with its own value before
    /// downloading the archive, so that what the call sets for them does
    /// not change the hash.
    pub archive_overrides: &'static [&'static str],
    /// When the fetcher checks the repository out instead; `None` when it
    /// always downloads the archive.
    pub checkout: Option<CheckoutRule>,
}

/// When a fetcher checks a repository out: the call sets one of
/// `selectors`; `fetchgit` is then given `unset` for the attributes the
/// call does not set.
#[derive(Debug)]
pub struct CheckoutRule {
    pub selectors: &'static [CheckoutSelector],
    pub unset: UnsetCheckoutArgs,
}

/// What a fetcher checks a repository out with for attributes the call
/// does not set; `None`: nothing is given, so `fetchgit`'s own default
/// applies.
#[derive(Debug, Clone, Copy)]
pub struct UnsetCheckoutArgs {
    pub leave_dot_git: Option<bool>,
    pub sparse_checkout: Option<&'static [&'static str]>,
    pub fetch_submodules: bool,
}

impl UnsetCheckoutArgs {
    /// `fetchgit`'s own defaults (`pkgs/build-support/fetchgit/default.nix`:
    /// `fetchSubmodules ? true`).
    pub const FETCHGIT: Self = Self {
        leave_dot_git: None,
        sparse_checkout: None,
        fetch_submodules: true,
    };

    /// `fetchgit`'s defaults but without submodules, as a `fetchFrom*` that
    /// passes the call's other attributes on as written gives them
    /// (`pkgs/build-support/fetchgithub/default.nix`: `fetchSubmodules =
    /// false; # This differs from fetchgit's default`;
    /// `pkgs/build-support/fetchsourcehut/default.nix`: `fetchSubmodules ?
    /// false`).
    pub const WITHOUT_SUBMODULES: Self = Self {
        fetch_submodules: false,
        ..Self::FETCHGIT
    };
}

/// `fetchFromGitHub`'s rule, shared by the forges built on it.
///
/// Every attribute of `fetchZipDefaults` selects a checkout, and
/// `leaveDotGit` and `sparseCheckout` are passed on as `null` when unset;
/// the archive is unpacked with its root stripped, and `extension =
/// "tar.gz"` is set after the call's attributes
/// (`pkgs/build-support/fetchgithub/default.nix`, `fetchZipDefaults`,
/// `fetchZipNullableArgs`).
pub const GITHUB_DOWNLOAD: DownloadRule = DownloadRule {
    strip_root: true,
    archive_overrides: &["extension"],
    checkout: Some(CheckoutRule {
        selectors: &[
            CheckoutSelector::ForceFetchGit,
            CheckoutSelector::FetchSubmodules,
            CheckoutSelector::LeaveDotGit,
            CheckoutSelector::DeepClone,
            CheckoutSelector::FetchLfs,
            CheckoutSelector::RootDir,
            CheckoutSelector::SparseCheckout,
            CheckoutSelector::PostCheckout,
        ],
        unset: UnsetCheckoutArgs::WITHOUT_SUBMODULES,
    }),
};

/// The attributes of `fetchgit` that take `null` as their default, and so
/// of a forge that passes them on as written.
///
/// `pkgs/build-support/fetchgit/default.nix`: `tag ? null`, `rev ? null`,
/// `leaveDotGit ? null`, `sparseCheckout ? null`, `nonConeMode ? null`,
/// `branchName ? null`.
pub const FETCHGIT_NULLABLE: &[&str] = &[
    "tag",
    "rev",
    "leaveDotGit",
    "sparseCheckout",
    "nonConeMode",
    "branchName",
];

/// The nullable attributes of `fetchFromGitHub` and the forges that call it.
///
/// `leaveDotGit` and `sparseCheckout` are `fetchZipNullableArgs`, and the
/// others of `FETCHGIT_NULLABLE` reach `fetchgit` as written
/// (`pkgs/build-support/fetchgithub/default.nix`).
pub const GITHUB_NULLABLE: &[&str] = FETCHGIT_NULLABLE;

/// The repository URL `fetchFromGitHub` builds: `https://{githubBase}/{owner}/{repo}`.
fn github_url(base: &str, parsed: &ParsedAttrs) -> Result<Repo, AttrError> {
    let owner = parsed.required_string("owner")?;
    let repo = parsed.required_string("repo")?;
    Ok(Repo::at(format!("https://{base}/{owner}/{repo}")))
}

/// The archive URL `fetchFromGitHub` builds: `{baseUrl}/archive/{rev}.tar.gz`,
/// with `rev` from `getRevWithTag`
/// (`pkgs/build-support/fetchgithub/default.nix`).
fn github_archive_url(base: &str, rev: ArchiveRev<'_>) -> String {
    format!("{base}/archive/{}.tar.gz", rev.with_tag_ref())
}

/// All registered forges. Adding one means implementing `Forge` in its own
/// file and adding it here — no other file needs to change.
pub const FORGES: &[&dyn Forge] = &[
    &github::GitHub,
    &gitlab::GitLab,
    &gitea::Gitea,
    &forgejo::Forgejo,
    &codeberg::Codeberg,
    &sourcehut::SourceHut,
    &bitbucket::Bitbucket,
    &repoorcz::RepoOrCz,
    &gitiles::Gitiles,
];

/// The forges whose web URLs (`WebUrl`) are recognized.
///
/// Their claims are tried in this order: `SourceHut` and GitLab by path shape, Bitbucket and GitHub
/// by domain, and Gitea last, for any other host (Forgejo and Codeberg
/// share its URL shapes).
pub const WEB_FORGES: &[&dyn WebForge] = &[
    &sourcehut::SourceHut,
    &gitlab::GitLab,
    &bitbucket::Bitbucket,
    &github::GitHub,
    &gitea::Gitea,
];

pub fn find_by_fn_name(name: &str) -> Option<&'static dyn Forge> {
    FORGES.iter().copied().find(|f| f.nixpkgs_fn_name() == name)
}

/// Strips a known URL scheme prefix: how a repository or URL is shown in
/// the diff.
pub(crate) fn strip_url_scheme(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("ssh://"))
        .or_else(|| url.strip_prefix("git://"))
        .unwrap_or(url)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn test_forge_fn_names_are_unique() {
        let names: HashSet<&str> = FORGES.iter().map(|f| f.nixpkgs_fn_name()).collect();
        assert_eq!(
            names.len(),
            FORGES.len(),
            "duplicate Forge::nixpkgs_fn_name() in FORGES"
        );
    }
}
