use crate::parser::{AttrError, ParsedAttrs};
use crate::remote::NewRef;

use super::{ArchiveRef, ArchiveRev, Forge, Repo, WebForge, WebRef, WebShape, web_url};

pub struct GitLab;

impl Forge for GitLab {
    fn nixpkgs_fn_name(&self) -> &'static str {
        "fetchFromGitLab"
    }

    fn nullable_keys(&self) -> &'static [&'static str] {
        // `pkgs/build-support/fetchgitlab/default.nix`: `tag ? null`, `rev ? null`,
        // `group ? null`; it
        // passes `branchName` and `nonConeMode` on to `fetchgit` as written,
        // and reads `leaveDotGit` and `sparseCheckout` itself.
        &["tag", "rev", "group", "branchName", "nonConeMode"]
    }

    /// `{protocol}://{domain}/{slug}`, archived through the API URL of the
    /// project, `{protocol}://{domain}/api/v4/projects/{slug}` with the slug
    /// escaped and `domain` verbatim (`pkgs/build-support/fetchgitlab/default.nix`:
    /// `protocol ? "https"`, `domain ? "gitlab.com"`, `slug` is
    /// `[group/]owner/repo`, `gitRepoUrl`, `escapedSlug`).
    fn repo(&self, parsed: &ParsedAttrs) -> Result<Repo, AttrError> {
        let owner = parsed.required_string("owner")?;
        let repo = parsed.required_string("repo")?;
        let protocol = parsed.string("protocol")?.unwrap_or("https");
        let domain = parsed.string("domain")?.unwrap_or("gitlab.com");
        let slug = parsed.string("group")?.map_or_else(
            || format!("{owner}/{repo}"),
            |group| format!("{group}/{owner}/{repo}"),
        );
        Ok(Repo {
            git_url: format!("{protocol}://{domain}/{slug}"),
            archive_base: format!(
                "{protocol}://{domain}/api/v4/projects/{}",
                escape(&slug, &['.', '/'])
            ),
        })
    }

    /// `{base}/repository/archive.tar.gz?sha={ref}`, the ref escaped
    /// (`pkgs/build-support/fetchgitlab/default.nix`: `escapedRevWithTag`).
    fn archive_url(&self, base: &str, rev: ArchiveRev<'_>) -> String {
        let rev = escape(&rev.with_tag_ref(), &['+', '%', '/']);
        format!("{base}/repository/archive.tar.gz?sha={rev}")
    }

    fn download_rule(&self) -> &'static super::DownloadRule {
        // `pkgs/build-support/fetchgitlab/default.nix`: `useFetchGit`, and
        // `fetchSubmodules ? false`, and `leaveDotGit ? false` and `sparseCheckout ? [ ]` passed to
        // `fetchgit`.
        use super::{CheckoutRule, CheckoutSelector, DownloadRule};
        &DownloadRule {
            strip_root: true,
            archive_overrides: &[],
            checkout: Some(CheckoutRule {
                selectors: &[
                    CheckoutSelector::FetchSubmodules,
                    CheckoutSelector::LeaveDotGit,
                    CheckoutSelector::DeepClone,
                    CheckoutSelector::ForceFetchGit,
                    CheckoutSelector::SparseCheckout,
                ],
                unset: super::UnsetCheckoutArgs {
                    leave_dot_git: Some(false),
                    sparse_checkout: Some(&[]),
                    fetch_submodules: false,
                },
            }),
        }
    }
}

/// `value` with each of `chars` percent-encoded, as nixpkgs'
/// `lib.replaceStrings` escapes the slug and ref of GitLab's archive URL.
fn escape(value: &str, chars: &[char]) -> String {
    value
        .chars()
        .map(|c| {
            if chars.contains(&c) {
                format!("%{:02X}", u32::from(c))
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// Any host: GitLab is recognized by its `/-/` paths, which self-hosted
/// instances share.
impl WebForge for GitLab {
    fn claims_web_url(&self, _domain: &str, path: &str) -> bool {
        ["/-/commit/", "/-/compare/", "/-/archive/"]
            .iter()
            .any(|marker| path.contains(marker))
    }

    /// Archives are `{project}/-/archive/{ref}/{basename}.tar.gz`.
    fn parse_web_path(&self, path: &str) -> Option<(String, WebRef)> {
        let archive = web_url::split_project(path, "/-/archive/").and_then(|(project, rest)| {
            let (ref_and_basename, suffix) = web_url::split_archive_suffix(rest)?;
            let (current, _basename) = ref_and_basename.split_once('/')?;
            let web_ref = WebRef {
                shape: WebShape::Archive(ArchiveRef::Bare),
                current: current.to_string(),
                suffix,
            };
            Some((project.to_string(), web_ref))
        });
        archive.or_else(|| web_url::parse_commit_or_compare(path, "/-/commit/", "/-/compare/"))
    }

    fn web_path(&self, project: &str, web_ref: &WebRef, new_ref: &NewRef) -> String {
        let WebRef { shape, suffix, .. } = web_ref;
        let name = new_ref.name();
        match shape {
            WebShape::Commit => format!("{project}/-/commit/{name}{suffix}"),
            WebShape::Compare { base } => {
                format!("{project}/-/compare/{base}...{name}{suffix}")
            }
            // GitLab archive URLs name the ref bare.
            WebShape::Archive(_) => {
                let repo = project.rsplit('/').next().unwrap_or(project);
                format!("{project}/-/archive/{name}/{repo}-{name}{suffix}")
            }
            // `parse_web_path` reads no GitHub release asset URL.
            WebShape::Release => unreachable!("a GitLab web URL is no GitHub release asset"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::AttrError;

    #[test]
    fn test_git_url_defaults_to_gitlab_com() {
        let parsed = ParsedAttrs::of(r#"{ owner = "foo"; repo = "bar"; }"#);
        assert_eq!(
            GitLab.repo(&parsed).map(|repo| repo.git_url),
            Ok("https://gitlab.com/foo/bar".to_string())
        );
    }

    #[test]
    fn test_git_url_honors_protocol_domain_and_group() {
        let parsed = ParsedAttrs::of(
            r#"{ protocol = "http"; domain = "gitlab.example.com"; group = "g"; owner = "foo"; repo = "bar"; }"#,
        );
        assert_eq!(
            GitLab.repo(&parsed).map(|repo| repo.git_url),
            Ok("http://gitlab.example.com/g/foo/bar".to_string())
        );
    }

    #[test]
    fn test_archive_url_is_the_api_url_with_slug_and_ref_escaped() {
        let at = |attrs: &str, rev| {
            let repo = GitLab.repo(&ParsedAttrs::of(attrs)).unwrap();
            GitLab.archive_url(&repo.archive_base, rev)
        };
        assert_eq!(
            at(
                r#"{ group = "g"; owner = "foo"; repo = "bar.js"; }"#,
                ArchiveRev::Tag("v1.0+x/y")
            ),
            "https://gitlab.com/api/v4/projects/g%2Ffoo%2Fbar%2Ejs/repository/archive.tar.gz?sha=refs%2Ftags%2Fv1.0%2Bx%2Fy"
        );
        assert_eq!(
            at(
                r#"{ owner = "foo"; repo = "bar"; }"#,
                ArchiveRev::Rev("abc")
            ),
            "https://gitlab.com/api/v4/projects/foo%2Fbar/repository/archive.tar.gz?sha=abc"
        );
    }

    #[test]
    fn test_archive_url_keeps_a_domain_with_a_path() {
        let parsed =
            ParsedAttrs::of(r#"{ domain = "example.com/gitlab"; owner = "o"; repo = "r"; }"#);
        let repo = GitLab.repo(&parsed).unwrap();
        assert_eq!(repo.git_url, "https://example.com/gitlab/o/r");
        assert_eq!(
            GitLab.archive_url(&repo.archive_base, ArchiveRev::Rev("abc")),
            "https://example.com/gitlab/api/v4/projects/o%2Fr/repository/archive.tar.gz?sha=abc"
        );
    }

    #[test]
    fn test_git_url_needs_owner_and_repo() {
        let parsed = ParsedAttrs::of(r#"{ owner = "foo"; }"#);
        assert_eq!(
            GitLab.repo(&parsed).map(|repo| repo.git_url),
            Err(AttrError::Unset("repo".to_string()))
        );
    }
}
