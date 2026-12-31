//! Web URLs of a forge's commits, compare ranges, archives and releases, as
//! `fetchpatch` and `fetchTarball` name them.
//!
//! A [`WebForge`] recognizes its own URL shapes and writes them back with a
//! different ref, so a `# follow:` directive or a newer tag can move the URL:
//!
//! - **Commit**: `/{project}/commit/{sha}[.patch|.diff]` (GitLab
//!   `/-/commit/`, Bitbucket `/commits/{sha}`).
//! - **Compare**: `/{project}/compare/{base}...{head}[.patch|.diff]` (GitLab
//!   `/-/compare/`). Only the three-dot form: two dots are ambiguous with
//!   the dots in a version.
//! - **Archive**: `/{project}/archive/[refs/tags/]{ref}.tar.gz` (GitLab
//!   `/-/archive/{ref}/{repo}-{ref}.tar.gz`, Bitbucket `/get/{ref}.tar.gz`).
//! - **Release asset** (GitHub only): `/releases/download/{tag}/{name}.tar.gz`.

use std::borrow::Cow;

use percent_encoding::percent_decode_str;

use super::{Forge, WEB_FORGES};
use crate::remote::{NewRef, RefKind, full_tag};
use crate::utils::VersionDetector;

/// Which kind of page a web URL names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebShape {
    Commit,
    /// A compare range; `base` stays when the head moves.
    Compare {
        base: String,
    },
    Archive(ArchiveRef),
    /// A release asset; `WebRef::suffix` is `/{name}.tar.gz`.
    Release,
}

/// How an archive URL names its ref.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveRef {
    /// `{ref}`.
    Bare,
    /// `refs/tags/{ref}`, which some hosts need to tell a tag from a branch.
    Tag,
}

impl ArchiveRef {
    /// What the URL writes before `new_ref`: a URL that named its ref as a
    /// tag names a new tag the same way; a commit is written bare, since
    /// `refs/tags/{sha}` names nothing.
    pub(super) const fn prefix(self, new_ref: &NewRef) -> &'static str {
        match (self, new_ref) {
            (Self::Tag, NewRef::Tag(_)) => RefKind::Tag.namespace(),
            (Self::Tag | Self::Bare, _) => "",
        }
    }
}

/// The ref a web URL names, and the file suffix after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebRef {
    pub(super) shape: WebShape,
    /// The ref that moves: the commit's SHA, the compare range's head or the
    /// archive's or release's ref (typically a version tag).
    pub(super) current: String,
    /// e.g. `.patch`, `.tar.gz`, `/{name}.tar.gz`, or empty.
    pub(super) suffix: String,
}

/// A forge whose web URLs can be recognized and
/// rewritten. Registered in `WEB_FORGES`, in the order their claims are
/// tried.
///
/// The default methods handle the `/archive/`, `/commit/` and
/// `/compare/` paths GitHub, Gitea-likes and `SourceHut` share.
pub trait WebForge: Forge {
    /// Whether a web URL on `domain` whose path is `path` belongs to this
    /// forge. The first forge in `WEB_FORGES` that claims a URL parses it.
    fn claims_web_url(&self, domain: &str, path: &str) -> bool;

    /// The project (`owner/repo`, GitLab subgroups included) and ref that
    /// `path` names.
    fn parse_web_path(&self, path: &str) -> Option<(String, WebRef)> {
        parse_shared_shapes(path)
    }

    /// The path of `web_ref`'s shape in `project`, naming `new_ref`.
    fn web_path(&self, project: &str, web_ref: &WebRef, new_ref: &NewRef) -> String {
        let WebRef {
            shape,
            current,
            suffix,
        } = web_ref;
        let name = new_ref.name();
        match shape {
            WebShape::Commit => format!("{project}/commit/{name}{suffix}"),
            WebShape::Compare { base } => format!("{project}/compare/{base}...{name}{suffix}"),
            WebShape::Archive(form) => {
                format!("{project}/archive/{}{name}{suffix}", form.prefix(new_ref))
            }
            WebShape::Release => format!(
                "{project}/releases/download/{name}{}",
                move_asset_version(suffix, current, name)
            ),
        }
    }
}

/// The archive, commit and compare paths GitHub, Gitea-likes and `SourceHut`
/// share.
pub(super) fn parse_shared_shapes(path: &str) -> Option<(String, WebRef)> {
    parse_archive(path, "/archive/")
        .or_else(|| parse_commit_or_compare(path, "/commit/", "/compare/"))
}

/// A web URL of a known forge.
pub struct WebUrl {
    forge: &'static dyn WebForge,
    /// e.g. `github.com`, `gitlab.example.com`, `git.sr.ht`.
    domain: String,
    /// `owner/repo`; GitLab may add subgroups, `SourceHut` keeps the `~`.
    project: String,
    web_ref: WebRef,
    /// The query string with its leading `?`, or empty. A fragment is
    /// dropped.
    query: String,
}

impl WebUrl {
    /// Recognizes `url` as a web URL of a forge in
    /// `WEB_FORGES`.
    #[must_use]
    pub fn parse(url: &str) -> Option<Self> {
        let url = url.trim();
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))?;
        let (before_fragment, _) = rest.split_once('#').unwrap_or((rest, ""));
        let (host_and_path, query) = before_fragment
            .split_once('?')
            .unwrap_or((before_fragment, ""));
        let (domain, path) = host_and_path.split_once('/')?;
        let forge = WEB_FORGES
            .iter()
            .copied()
            .find(|forge| forge.claims_web_url(domain, path))?;
        let (project, web_ref) = forge.parse_web_path(path)?;
        Some(Self {
            forge,
            domain: domain.to_string(),
            project,
            web_ref,
            query: if query.is_empty() {
                String::new()
            } else {
                format!("?{query}")
            },
        })
    }

    /// The HTTPS remote of the project, for `git ls-remote`.
    #[must_use]
    pub fn git_remote_url(&self) -> String {
        format!("https://{}/{}", self.domain, self.project)
    }

    /// `domain/project`, as shown to the user.
    #[must_use]
    pub fn display_target(&self) -> String {
        format!("{}/{}", self.domain, self.project)
    }

    /// The commit's SHA, the compare range's head, or the archive's or
    /// release's tag.
    #[must_use]
    pub fn current_ref(&self) -> &str {
        &self.web_ref.current
    }

    /// Whether the URL names a release asset, which is served only under its
    /// tag, not under a commit.
    #[must_use]
    pub const fn is_release(&self) -> bool {
        matches!(self.web_ref.shape, WebShape::Release)
    }

    /// The ref the URL is at: in full where it can only be a tag, for a release
    /// asset and an archive of `refs/tags/<tag>`.
    #[must_use]
    pub fn full_ref(&self) -> Cow<'_, str> {
        match self.web_ref.shape {
            WebShape::Release | WebShape::Archive(ArchiveRef::Tag) => {
                Cow::Owned(full_tag(self.current_ref()))
            }
            WebShape::Commit | WebShape::Compare { .. } | WebShape::Archive(ArchiveRef::Bare) => {
                Cow::Borrowed(self.current_ref())
            }
        }
    }

    /// Whether the URL is that of a commit, which names it by its SHA only.
    #[must_use]
    pub const fn is_commit(&self) -> bool {
        matches!(self.web_ref.shape, WebShape::Commit)
    }

    #[must_use]
    pub fn is_version_ref(&self) -> bool {
        VersionDetector::is_version(self.current_ref())
    }

    /// The same URL naming `new_ref` instead, query kept.
    #[must_use]
    pub fn replace_ref(&self, new_ref: &NewRef) -> String {
        format!(
            "https://{}/{}{}",
            self.domain,
            self.forge.web_path(&self.project, &self.web_ref, new_ref),
            self.query
        )
    }
}

/// `path` with `marker` (e.g. `/commit/`) splitting it into a project of at
/// least `owner/repo` and the rest.
pub(super) fn split_project<'a>(path: &'a str, marker: &str) -> Option<(&'a str, &'a str)> {
    let idx = path.find(marker)?;
    let project = &path[..idx];
    if project.is_empty() || !project.contains('/') {
        return None;
    }
    Some((project, &path[idx + marker.len()..]))
}

/// Splits `{ref}{ext}` on the first of `extensions` it ends with. A segment
/// without any dot is a bare ref with no suffix; any other extension is not
/// recognized.
fn split_suffix(s: &str, extensions: &[&str]) -> Option<(String, String)> {
    if s.is_empty() {
        return None;
    }
    for ext in extensions {
        if let Some(base) = s.strip_suffix(ext)
            && !base.is_empty()
        {
            return Some((base.to_string(), (*ext).to_string()));
        }
    }
    if s.contains('.') {
        return None;
    }
    Some((s.to_string(), String::new()))
}

/// The suffixes a commit or compare URL takes to serve a patch: GitHub and
/// GitLab serve both for a commit (checked against github.com and
/// gitlab.com), and git.sr.ht serves `.patch`.
const PATCH_EXTENSIONS: &[&str] = &[".patch", ".diff"];
/// The archive format recognized in a forge archive URL: `.tar.gz`, which
/// every forge serves and the only one `UnpackedTarball` unpacks
/// (`src/utils/tarball.rs`, gzip only).
const ARCHIVE_EXTENSIONS: &[&str] = &[".tar.gz"];

pub(super) fn split_archive_suffix(s: &str) -> Option<(String, String)> {
    split_suffix(s, ARCHIVE_EXTENSIONS)
}

/// A commit URL (`{project}{commit_marker}{sha}[.ext]`) or a compare URL
/// (`{project}{compare_marker}{base}...{head}[.ext]`).
pub(super) fn parse_commit_or_compare(
    path: &str,
    commit_marker: &str,
    compare_marker: &str,
) -> Option<(String, WebRef)> {
    if let Some((project, rest)) = split_project(path, commit_marker) {
        let (current, suffix) = split_suffix(rest, PATCH_EXTENSIONS)?;
        let shape = WebShape::Commit;
        return Some((
            project.to_string(),
            WebRef {
                shape,
                current,
                suffix,
            },
        ));
    }
    let (project, rest) = split_project(path, compare_marker)?;
    let (range, suffix) = split_suffix(rest, PATCH_EXTENSIONS)?;
    let (base, head) = range.split_once("...")?;
    if base.is_empty() || head.is_empty() {
        return None;
    }
    let shape = WebShape::Compare {
        base: base.to_string(),
    };
    let current = head.to_string();
    Some((
        project.to_string(),
        WebRef {
            shape,
            current,
            suffix,
        },
    ))
}

/// An archive URL `{project}{marker}[refs/tags/]{ref}.{ext}`.
pub(super) fn parse_archive(path: &str, marker: &str) -> Option<(String, WebRef)> {
    let (project, rest) = split_project(path, marker)?;
    let (form, rest) = rest
        .strip_prefix(RefKind::Tag.namespace())
        .map_or((ArchiveRef::Bare, rest), |rest| (ArchiveRef::Tag, rest));
    let (current, suffix) = split_archive_suffix(rest)?;
    let shape = WebShape::Archive(form);
    Some((
        project.to_string(),
        WebRef {
            shape,
            current,
            suffix,
        },
    ))
}

/// A release asset URL `{project}/releases/download/{tag}/{name}.tar.gz`. The
/// name is the last path segment, so a tag may hold a `/`. GitHub links to a
/// `/` in a tag as `%2F` and to a `+` in either as `%2B`, and serves both forms.
pub(super) fn parse_release(path: &str) -> Option<(String, WebRef)> {
    let (project, rest) = split_project(path, "/releases/download/")?;
    let (tag, asset) = rest.rsplit_once('/')?;
    let decode = |s| Some(percent_decode_str(s).decode_utf8().ok()?.into_owned());
    if tag.is_empty() || !ARCHIVE_EXTENSIONS.iter().any(|ext| asset.ends_with(ext)) {
        return None;
    }
    Some((
        project.to_string(),
        WebRef {
            shape: WebShape::Release,
            current: decode(tag)?,
            suffix: format!("/{}", decode(asset)?),
        },
    ))
}

/// The asset name `asset` once its release moves from the tag `current` to
/// `new`: the first of the `VersionDetector::spellings` of `current` it holds
/// becomes the same of `new`. A name with none of them stays.
fn move_asset_version(asset: &str, current: &str, new: &str) -> String {
    std::iter::zip(
        VersionDetector::spellings(current),
        VersionDetector::spellings(new),
    )
    .find_map(|(current, new)| replace_whole(asset, &current, &new))
    .unwrap_or_else(|| asset.to_string())
}

/// `text` with every whole `version` in it replaced by `new`, or `None` when
/// it holds none. One inside a longer word or number (`11.2`, `1.2rc1`) or
/// dotted version (`1.2.1`, `3.1.2`) is not whole; one after a `v` is.
fn replace_whole(text: &str, version: &str, new: &str) -> Option<String> {
    if version.is_empty() {
        return None;
    }
    let mut replaced = String::new();
    let mut rest = 0;
    for (start, _) in text.match_indices(version) {
        let end = start + version.len();
        let before = &text[..start];
        let mut before = before.strip_suffix('v').unwrap_or(before).chars().rev();
        let mut after = text[end..].chars();
        if !continues_version(before.next(), before.next())
            && !continues_version(after.next(), after.next())
        {
            replaced.push_str(&text[rest..start]);
            replaced.push_str(new);
            rest = end;
        }
    }
    (rest > 0).then(|| replaced + &text[rest..])
}

/// Whether the character `next` to a version, and the one `beyond` it, make
/// the version part of something longer.
fn continues_version(next: Option<char>, beyond: Option<char>) -> bool {
    match next {
        Some('.') => beyond.is_some_and(|c| c.is_ascii_digit()),
        Some(c) => c.is_ascii_alphanumeric(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `info`'s URL naming `new_ref`: a commit when it is a full commit id
    /// or starts with `newsha`, a tag otherwise.
    fn replaced(info: &WebUrl, new_ref: &str) -> String {
        let new_ref = if new_ref.starts_with("newsha") || crate::utils::is_commit_hash(new_ref) {
            NewRef::Commit(new_ref.to_string())
        } else {
            NewRef::Tag(new_ref.to_string())
        };
        info.replace_ref(&new_ref)
    }

    #[test]
    fn an_archive_naming_a_tag_writes_a_followed_commit_bare() {
        let sha = "0f14e030b3a9391e761c03ce3c260730a78a4db6";
        for (url, new_url) in [
            (
                "https://github.com/owner/repo/archive/refs/tags/v1.0.0.tar.gz",
                format!("https://github.com/owner/repo/archive/{sha}.tar.gz"),
            ),
            (
                "https://bitbucket.org/owner/repo/get/refs/tags/v1.0.0.tar.gz",
                format!("https://bitbucket.org/owner/repo/get/{sha}.tar.gz"),
            ),
        ] {
            let info = WebUrl::parse(url).unwrap();
            assert_eq!(info.replace_ref(&NewRef::Commit(sha.to_string())), new_url);
        }
    }

    // -- GitHub commit (patch) ---------------------------------------------------

    #[test]
    fn test_parse_github_commit_patch() {
        let info =
            WebUrl::parse("https://github.com/owner/repo/commit/abc123def456.patch").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitHub");
        assert_eq!(info.domain, "github.com");
        assert_eq!(info.project, "owner/repo");
        assert_eq!(info.current_ref(), "abc123def456");
        assert_eq!(info.git_remote_url(), "https://github.com/owner/repo");
        assert_eq!(
            replaced(&info, "newsha789"),
            "https://github.com/owner/repo/commit/newsha789.patch"
        );
    }

    #[test]
    fn test_parse_github_commit_diff() {
        let info = WebUrl::parse("https://github.com/owner/repo/commit/abc123.diff").unwrap();
        assert_eq!(info.current_ref(), "abc123");
        assert_eq!(
            replaced(&info, "newsha"),
            "https://github.com/owner/repo/commit/newsha.diff"
        );
    }

    #[test]
    fn test_parse_github_commit_full_sha() {
        let sha = "0f14e030b3a9391e761c03ce3c260730a78a4db6";
        let url = format!("https://github.com/owner/repo/commit/{}.patch", sha);
        let info = WebUrl::parse(&url).unwrap();
        assert_eq!(info.current_ref(), sha);
    }

    #[test]
    fn test_parse_github_commit_tag_as_ref() {
        let info = WebUrl::parse("https://github.com/owner/repo/commit/v1.0.0.patch").unwrap();
        assert_eq!(info.current_ref(), "v1.0.0");
    }

    // -- GitHub compare (patch) -------------------------------------------------

    #[test]
    fn test_parse_github_compare_patch() {
        let info =
            WebUrl::parse("https://github.com/owner/repo/compare/v1.0.0...v2.0.0.patch").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitHub");
        assert_eq!(info.project, "owner/repo");
        assert_eq!(
            info.web_ref,
            WebRef {
                shape: WebShape::Compare {
                    base: "v1.0.0".to_string(),
                },
                current: "v2.0.0".to_string(),
                suffix: ".patch".to_string(),
            }
        );
        assert_eq!(info.current_ref(), "v2.0.0");
        assert_eq!(
            replaced(&info, "v3.0.0"),
            "https://github.com/owner/repo/compare/v1.0.0...v3.0.0.patch"
        );
    }

    #[test]
    fn test_parse_github_compare_diff() {
        let info =
            WebUrl::parse("https://github.com/owner/repo/compare/v1.0.0...v2.0.0.diff").unwrap();
        assert_eq!(info.current_ref(), "v2.0.0");
        assert_eq!(
            replaced(&info, "v3.0.0"),
            "https://github.com/owner/repo/compare/v1.0.0...v3.0.0.diff"
        );
    }

    #[test]
    fn test_parse_github_commit_with_query() {
        let info = WebUrl::parse("https://github.com/owner/repo/commit/abc123.patch?full_index=1")
            .unwrap();
        assert_eq!(info.current_ref(), "abc123");
        assert_eq!(info.query, "?full_index=1");
        assert_eq!(
            replaced(&info, "newsha"),
            "https://github.com/owner/repo/commit/newsha.patch?full_index=1"
        );
    }

    #[test]
    fn test_parse_github_compare_with_query() {
        let info = WebUrl::parse("https://github.com/owner/repo/compare/v1.0.0...v2.0.0.patch?w=1")
            .unwrap();
        assert_eq!(info.query, "?w=1");
        assert_eq!(
            replaced(&info, "v3.0.0"),
            "https://github.com/owner/repo/compare/v1.0.0...v3.0.0.patch?w=1"
        );
    }

    #[test]
    fn test_parse_github_commit_with_fragment() {
        let info = WebUrl::parse("https://github.com/owner/repo/commit/abc123.patch#diff").unwrap();
        assert_eq!(info.current_ref(), "abc123");
        assert_eq!(info.query, "");
    }

    #[test]
    fn test_parse_github_commit_with_query_and_fragment() {
        let info =
            WebUrl::parse("https://github.com/owner/repo/commit/abc123.patch?full_index=1#diff")
                .unwrap();
        assert_eq!(info.current_ref(), "abc123");
        assert_eq!(info.query, "?full_index=1");
    }

    // -- GitHub archive (tarball) -----------------------------------------------

    #[test]
    fn test_parse_github_archive_tarball() {
        let info = WebUrl::parse("https://github.com/owner/repo/archive/v1.0.0.tar.gz").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitHub");
        assert_eq!(info.project, "owner/repo");
        assert_eq!(
            info.web_ref,
            WebRef {
                shape: WebShape::Archive(ArchiveRef::Bare),
                current: "v1.0.0".to_string(),
                suffix: ".tar.gz".to_string(),
            }
        );
        assert_eq!(info.current_ref(), "v1.0.0");
        assert!(info.is_version_ref());
        assert_eq!(
            replaced(&info, "v2.0.0"),
            "https://github.com/owner/repo/archive/v2.0.0.tar.gz"
        );
    }

    #[test]
    fn test_parse_github_archive_refs_tags() {
        let info =
            WebUrl::parse("https://github.com/owner/repo/archive/refs/tags/v1.0.0.tar.gz").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitHub");
        assert_eq!(
            info.web_ref,
            WebRef {
                shape: WebShape::Archive(ArchiveRef::Tag),
                current: "v1.0.0".to_string(),
                suffix: ".tar.gz".to_string(),
            }
        );
        // The URL keeps naming the ref as a tag.
        assert_eq!(
            replaced(&info, "v2.0.0"),
            "https://github.com/owner/repo/archive/refs/tags/v2.0.0.tar.gz"
        );
    }

    #[test]
    fn an_archive_other_than_tar_gz_is_not_recognized() {
        for url in [
            "https://github.com/owner/repo/archive/v1.0.0.zip",
            "https://gitlab.com/owner/repo/-/archive/v1.0.0/repo-v1.0.0.zip",
            "https://gitlab.com/owner/repo/-/archive/v1.0.0/repo-v1.0.0.tar.bz2",
        ] {
            assert!(WebUrl::parse(url).is_none(), "{url}");
        }
    }

    // -- GitLab commit (patch) ---------------------------------------------------

    #[test]
    fn test_parse_gitlab_commit_patch() {
        let info = WebUrl::parse("https://gitlab.com/owner/repo/-/commit/abc123.patch").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitLab");
        assert_eq!(info.domain, "gitlab.com");
        assert_eq!(info.project, "owner/repo");
        assert_eq!(info.current_ref(), "abc123");
        assert_eq!(info.git_remote_url(), "https://gitlab.com/owner/repo");
    }

    #[test]
    fn test_parse_gitlab_compare_patch() {
        let info =
            WebUrl::parse("https://gitlab.com/owner/repo/-/compare/v1.0.0...v2.0.0.diff").unwrap();
        assert_eq!(info.current_ref(), "v2.0.0");
        assert_eq!(
            replaced(&info, "v3.0.0"),
            "https://gitlab.com/owner/repo/-/compare/v1.0.0...v3.0.0.diff"
        );
    }

    #[test]
    fn test_parse_gitlab_custom_domain() {
        let info = WebUrl::parse("https://gitlab.example.com/group/project/-/commit/abc123.patch")
            .unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitLab");
        assert_eq!(info.domain, "gitlab.example.com");
        assert_eq!(info.project, "group/project");
    }

    #[test]
    fn test_parse_gitlab_nested_group() {
        let info = WebUrl::parse("https://gitlab.com/group/subgroup/project/-/commit/abc123.patch")
            .unwrap();
        assert_eq!(info.project, "group/subgroup/project");
        assert_eq!(
            info.git_remote_url(),
            "https://gitlab.com/group/subgroup/project"
        );
    }

    #[test]
    fn test_parse_gitlab_compare_custom_domain() {
        let info =
            WebUrl::parse("https://gitlab.corp.com/team/lib/-/compare/v1.0.0...v2.0.0.patch")
                .unwrap();
        assert_eq!(info.current_ref(), "v2.0.0");
        assert_eq!(
            replaced(&info, "v3.0.0"),
            "https://gitlab.corp.com/team/lib/-/compare/v1.0.0...v3.0.0.patch"
        );
    }

    // -- GitLab archive (tarball) -----------------------------------------------

    #[test]
    fn test_parse_gitlab_archive_tarball() {
        let info =
            WebUrl::parse("https://gitlab.com/owner/repo/-/archive/v1.0.0/repo-v1.0.0.tar.gz")
                .unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitLab");
        assert_eq!(info.project, "owner/repo");
        assert_eq!(
            info.web_ref,
            WebRef {
                shape: WebShape::Archive(ArchiveRef::Bare),
                current: "v1.0.0".to_string(),
                suffix: ".tar.gz".to_string(),
            }
        );
        assert_eq!(info.current_ref(), "v1.0.0");
        assert_eq!(
            replaced(&info, "v2.0.0"),
            "https://gitlab.com/owner/repo/-/archive/v2.0.0/repo-v2.0.0.tar.gz"
        );
    }

    #[test]
    fn test_parse_gitlab_archive_nested_group() {
        let info = WebUrl::parse(
            "https://gitlab.com/group/subgroup/proj/-/archive/v1.0.0/proj-v1.0.0.tar.gz",
        )
        .unwrap();
        assert_eq!(info.project, "group/subgroup/proj");
        assert_eq!(
            replaced(&info, "v2.0.0"),
            "https://gitlab.com/group/subgroup/proj/-/archive/v2.0.0/proj-v2.0.0.tar.gz"
        );
    }

    // -- Codeberg / Gitea / Forgejo (patch) --------------------------------------

    #[test]
    fn test_parse_codeberg_commit_patch() {
        let info = WebUrl::parse("https://codeberg.org/owner/repo/commit/abc123.patch").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitea");
        assert_eq!(info.domain, "codeberg.org");
        assert_eq!(info.project, "owner/repo");
        assert_eq!(info.git_remote_url(), "https://codeberg.org/owner/repo");
    }

    #[test]
    fn test_parse_gitea_commit_patch() {
        let info =
            WebUrl::parse("https://gitea.example.com/owner/repo/commit/abc123.patch").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitea");
        assert_eq!(info.domain, "gitea.example.com");
        assert_eq!(
            info.git_remote_url(),
            "https://gitea.example.com/owner/repo"
        );
    }

    #[test]
    fn test_parse_gitea_compare_patch() {
        let info =
            WebUrl::parse("https://gitea.example.com/owner/repo/compare/v1.0.0...v2.0.0.patch")
                .unwrap();
        assert_eq!(info.current_ref(), "v2.0.0");
    }

    #[test]
    fn test_parse_forgejo_compare_diff() {
        let info = WebUrl::parse("https://forgejo.dev/org/proj/compare/v0.1...v0.2.diff").unwrap();
        assert_eq!(info.current_ref(), "v0.2");
    }

    // -- Gitea/Codeberg archive (tarball) ---------------------------------------

    #[test]
    fn test_parse_gitea_archive_tarball() {
        let info =
            WebUrl::parse("https://gitea.example.com/owner/repo/archive/v1.0.0.tar.gz").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitea");
        assert_eq!(info.project, "owner/repo");
        assert_eq!(
            info.web_ref,
            WebRef {
                shape: WebShape::Archive(ArchiveRef::Bare),
                current: "v1.0.0".to_string(),
                suffix: ".tar.gz".to_string(),
            }
        );
        assert_eq!(
            replaced(&info, "v2.0.0"),
            "https://gitea.example.com/owner/repo/archive/v2.0.0.tar.gz"
        );
    }

    #[test]
    fn test_parse_codeberg_archive_tarball() {
        let info = WebUrl::parse("https://codeberg.org/owner/repo/archive/v1.0.0.tar.gz").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitea");
        assert_eq!(
            replaced(&info, "v2.0.0"),
            "https://codeberg.org/owner/repo/archive/v2.0.0.tar.gz"
        );
    }

    // -- SourceHut (patch) -------------------------------------------------------

    #[test]
    fn test_parse_sourcehut_commit_patch() {
        let info = WebUrl::parse("https://git.sr.ht/~owner/repo/commit/abc123.patch").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromSourcehut");
        assert_eq!(info.domain, "git.sr.ht");
        assert_eq!(info.project, "~owner/repo");
        assert_eq!(info.current_ref(), "abc123");
        assert_eq!(info.git_remote_url(), "https://git.sr.ht/~owner/repo");
        assert_eq!(
            replaced(&info, "newsha"),
            "https://git.sr.ht/~owner/repo/commit/newsha.patch"
        );
    }

    #[test]
    fn test_an_unknown_suffix_is_not_recognized() {
        assert!(WebUrl::parse("https://git.sr.ht/~owner/repo/commit/abc123.mbox").is_none());
        assert!(WebUrl::parse("https://github.com/o/r/archive/v1.0.tar.xz").is_none());
    }

    #[test]
    fn test_parse_sourcehut_custom_domain() {
        let info =
            WebUrl::parse("https://git.custom.sr.ht/~owner/repo/commit/abc123.patch").unwrap();
        assert_eq!(info.domain, "git.custom.sr.ht");
        assert_eq!(info.project, "~owner/repo");
    }

    // -- SourceHut archive (tarball) ---------------------------------------------

    #[test]
    fn test_parse_sourcehut_archive_tarball() {
        let info = WebUrl::parse("https://git.sr.ht/~owner/repo/archive/v1.0.0.tar.gz").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromSourcehut");
        assert_eq!(info.project, "~owner/repo");
        assert_eq!(
            info.web_ref,
            WebRef {
                shape: WebShape::Archive(ArchiveRef::Bare),
                current: "v1.0.0".to_string(),
                suffix: ".tar.gz".to_string(),
            }
        );
        assert_eq!(
            replaced(&info, "v2.0.0"),
            "https://git.sr.ht/~owner/repo/archive/v2.0.0.tar.gz"
        );
    }

    // -- Bitbucket (patch) ------------------------------------------------------

    #[test]
    fn test_parse_bitbucket_commit() {
        let info = WebUrl::parse("https://bitbucket.org/owner/repo/commits/abc123").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromBitbucket");
        assert_eq!(info.domain, "bitbucket.org");
        assert_eq!(info.project, "owner/repo");
        assert_eq!(info.current_ref(), "abc123");
        assert_eq!(info.git_remote_url(), "https://bitbucket.org/owner/repo");
        assert_eq!(
            replaced(&info, "newsha"),
            "https://bitbucket.org/owner/repo/commits/newsha"
        );
    }

    #[test]
    fn test_parse_bitbucket_commit_full_sha() {
        let sha = "0f14e030b3a9391e761c03ce3c260730a78a4db6";
        let url = format!("https://bitbucket.org/owner/repo/commits/{}", sha);
        let info = WebUrl::parse(&url).unwrap();
        assert_eq!(info.current_ref(), sha);
    }

    // -- Bitbucket archive (tarball) ---------------------------------------------

    #[test]
    fn test_parse_bitbucket_archive_tarball() {
        let info = WebUrl::parse("https://bitbucket.org/owner/repo/get/v1.0.0.tar.gz").unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromBitbucket");
        assert_eq!(info.project, "owner/repo");
        assert_eq!(
            info.web_ref,
            WebRef {
                shape: WebShape::Archive(ArchiveRef::Bare),
                current: "v1.0.0".to_string(),
                suffix: ".tar.gz".to_string(),
            }
        );
        assert_eq!(
            replaced(&info, "v2.0.0"),
            "https://bitbucket.org/owner/repo/get/v2.0.0.tar.gz"
        );
    }

    #[test]
    fn test_parse_bitbucket_archive_refs_tags() {
        let info =
            WebUrl::parse("https://bitbucket.org/owner/repo/get/refs/tags/v1.0.0.tar.gz").unwrap();
        assert_eq!(
            info.web_ref,
            WebRef {
                shape: WebShape::Archive(ArchiveRef::Tag),
                current: "v1.0.0".to_string(),
                suffix: ".tar.gz".to_string(),
            }
        );
        // The URL keeps naming the ref as a tag.
        assert_eq!(
            replaced(&info, "v2.0.0"),
            "https://bitbucket.org/owner/repo/get/refs/tags/v2.0.0.tar.gz"
        );
    }

    // -- Edge cases --------------------------------------------------------------

    #[test]
    fn test_parse_unknown_url_returns_none() {
        assert!(WebUrl::parse("https://example.com/some/path").is_none());
    }

    #[test]
    fn test_parse_http_url() {
        let result = WebUrl::parse("http://github.com/owner/repo/commit/abc123.patch").unwrap();
        assert_eq!(result.domain, "github.com");
        assert_eq!(result.project, "owner/repo");
    }

    #[test]
    fn test_parse_compare_no_ellipsis_returns_none() {
        assert!(WebUrl::parse("https://github.com/owner/repo/compare/v1.0.0.patch").is_none());
    }

    #[test]
    fn test_parse_empty_url_returns_none() {
        assert!(WebUrl::parse("").is_none());
    }

    #[test]
    fn test_parse_no_domain_path_returns_none() {
        assert!(WebUrl::parse("https://github.com").is_none());
    }

    #[test]
    fn test_parse_wrong_extension_returns_none() {
        assert!(WebUrl::parse("https://github.com/owner/repo/commit/abc123.txt").is_none());
    }

    #[test]
    fn test_parse_github_no_extension() {
        let info = WebUrl::parse("https://github.com/owner/repo/commit/abc123").unwrap();
        assert_eq!(info.current_ref(), "abc123");
        assert_eq!(
            replaced(&info, "newsha"),
            "https://github.com/owner/repo/commit/newsha"
        );
    }

    #[test]
    fn test_is_version_ref() {
        let info =
            WebUrl::parse("https://github.com/owner/repo/compare/v1.0.0...v2.0.0.patch").unwrap();
        assert!(info.is_version_ref());
    }

    #[test]
    fn test_parse_github_compare_with_sha_head() {
        let info =
            WebUrl::parse("https://github.com/owner/repo/compare/v1.0.0...abc123def456.patch")
                .unwrap();
        // head is a SHA, not a version
        assert!(!info.is_version_ref());
    }

    #[test]
    fn test_archive_version_ref() {
        let info = WebUrl::parse("https://github.com/owner/repo/archive/v1.0.0.tar.gz").unwrap();
        assert!(info.is_version_ref());
    }

    #[test]
    fn test_archive_sha_ref_not_version() {
        let info =
            WebUrl::parse("https://github.com/owner/repo/archive/abc123def456.tar.gz").unwrap();
        assert!(!info.is_version_ref());
    }

    // -- GitHub release tarball -----------------------------------------------

    #[test]
    fn test_parse_github_release_tarball() {
        let info =
            WebUrl::parse("https://github.com/tmux/tmux/releases/download/3.4/tmux-3.4.tar.gz")
                .unwrap();
        assert_eq!(info.forge.nixpkgs_fn_name(), "fetchFromGitHub");
        assert_eq!(info.domain, "github.com");
        assert_eq!(info.project, "tmux/tmux");
        assert_eq!(info.git_remote_url(), "https://github.com/tmux/tmux");
        assert!(info.is_release());
        assert_eq!(info.current_ref(), "3.4");
        assert!(info.is_version_ref());
        assert_eq!(
            replaced(&info, "3.5"),
            "https://github.com/tmux/tmux/releases/download/3.5/tmux-3.5.tar.gz"
        );
    }

    #[test]
    fn a_release_asset_name_moves_with_the_tag_only_where_it_names_the_version() {
        for (url, new_tag, new_url) in [
            (
                "https://github.com/o/r/releases/download/v1.2.0/pkg-v1.2.0.tar.gz",
                "v1.3.0",
                "https://github.com/o/r/releases/download/v1.3.0/pkg-v1.3.0.tar.gz",
            ),
            (
                "https://github.com/o/r/releases/download/v1.2.0/pkg-1.2.0.tar.gz",
                "v1.3.0",
                "https://github.com/o/r/releases/download/v1.3.0/pkg-1.3.0.tar.gz",
            ),
            (
                "https://github.com/o/r/releases/download/release-1.2.0/pkg-1.2.0.tar.gz",
                "release-1.3.0",
                "https://github.com/o/r/releases/download/release-1.3.0/pkg-1.3.0.tar.gz",
            ),
            // Asset names without the version segment stay as written.
            (
                "https://github.com/o/r/releases/download/v1.2.0/source.tar.gz",
                "v1.3.0",
                "https://github.com/o/r/releases/download/v1.3.0/source.tar.gz",
            ),
            // A version embedded in a longer number, word or dotted version
            // is not a segment of its own.
            (
                "https://github.com/o/r/releases/download/1.2/pkg-11.2-1.2.1-3.1.2-1.2rc1.tar.gz",
                "1.3",
                "https://github.com/o/r/releases/download/1.3/pkg-11.2-1.2.1-3.1.2-1.2rc1.tar.gz",
            ),
            (
                "https://github.com/o/r/releases/download/1.2/pkg-linux_1.2.tar.gz",
                "1.3",
                "https://github.com/o/r/releases/download/1.3/pkg-linux_1.3.tar.gz",
            ),
            (
                "https://github.com/o/r/releases/download/1.2/1.2-pkg-1.2.tar.gz",
                "1.3",
                "https://github.com/o/r/releases/download/1.3/1.3-pkg-1.3.tar.gz",
            ),
            (
                "https://github.com/o/r/releases/download/4/mpv4-pkg-v4.tar.gz",
                "5",
                "https://github.com/o/r/releases/download/5/mpv4-pkg-v5.tar.gz",
            ),
            (
                "https://github.com/o/r/releases/download/curl-8_5_0/curl-8.5.0.tar.gz",
                "curl-8_6_0",
                "https://github.com/o/r/releases/download/curl-8_6_0/curl-8.6.0.tar.gz",
            ),
            (
                "https://github.com/o/r/releases/download/20251010/pkg-3.12%2B20251010-x86_64.tar.gz",
                "20251014",
                "https://github.com/o/r/releases/download/20251014/pkg-3.12+20251014-x86_64.tar.gz",
            ),
        ] {
            let info = WebUrl::parse(url).unwrap();
            assert!(info.is_release(), "{url}");
            assert_eq!(replaced(&info, new_tag), new_url, "{url}");
        }
    }

    #[test]
    fn a_release_asset_url_keeps_query_and_a_slash_in_its_tag() {
        for tag in ["release/v1.2", "release%2Fv1.2"] {
            let info = WebUrl::parse(&format!(
                "https://github.com/o/r/releases/download/{tag}/pkg-1.2.tar.gz?download=1#top"
            ))
            .unwrap();
            assert_eq!(info.current_ref(), "release/v1.2");
            assert_eq!(
                replaced(&info, "release/v1.3"),
                "https://github.com/o/r/releases/download/release/v1.3/pkg-1.3.tar.gz?download=1"
            );
        }
    }

    #[test]
    fn malformed_or_non_tarball_release_urls_are_not_recognized() {
        for url in [
            "https://github.com/owner/repo/releases/download/v1.0.0/pkg-1.0.0.zip",
            "https://github.com/owner/repo/releases/download/v1.0.0/pkg-1.0.0.tar.xz",
            "https://github.com/owner/repo/releases/download/v1.0.0/pkg-1.0.0.tgz",
            "https://github.com/owner/repo/releases/download/v1.0.0/pkg.tar.gz.sig",
            "https://github.com/owner/repo/releases/download/v1.0.0/",
            "https://github.com/owner/repo/releases/download//pkg.tar.gz",
            "https://github.com/owner/repo/releases/download/",
            // Other forges' release URLs are not GitHub's (Gitea claims every
            // other host, but does not parse release paths).
            "https://gitea.example.com/owner/repo/releases/download/v1.0.0/pkg.tar.gz",
            "https://codeberg.org/owner/repo/releases/download/v1.0.0/pkg.tar.gz",
            "https://gitlab.com/owner/repo/releases/download/v1.0.0/pkg.tar.gz",
        ] {
            assert!(WebUrl::parse(url).is_none(), "{url}");
        }
    }
}
