use crate::parser::{AttrError, ParsedAttrs};
use crate::remote::NewRef;

use super::{ArchiveRev, Forge, Repo, WebForge, WebRef, WebShape, web_url};

pub struct Bitbucket;

impl Forge for Bitbucket {
    fn nixpkgs_fn_name(&self) -> &'static str {
        "fetchFromBitbucket"
    }

    fn nullable_keys(&self) -> &'static [&'static str] {
        // `pkgs/build-support/fetchbitbucket/default.nix`: `tag ? null`, `rev ?
        // null`; `leaveDotGit` only selects a checkout when `true`, and a
        // `null` one reaches `fetchgit` through `passthruAttrs`, which reads
        // it as its default; `branchName` and `nonConeMode` reach `fetchgit`
        // as written.
        &["tag", "rev", "leaveDotGit", "branchName", "nonConeMode"]
    }

    fn repo(&self, parsed: &ParsedAttrs) -> Result<Repo, AttrError> {
        let owner = parsed.required_string("owner")?;
        let repo = parsed.required_string("repo")?;
        Ok(Repo::at(format!("https://bitbucket.org/{owner}/{repo}")))
    }

    /// `{baseUrl}/get/{revWithTag}.tar.gz`, the tag URL-escaped
    /// (`pkgs/build-support/fetchbitbucket/default.nix`: `revWithTag`).
    fn archive_url(&self, base: &str, rev: ArchiveRev<'_>) -> String {
        let rev = match rev {
            ArchiveRev::Tag(tag) => ArchiveRev::Tag(&escape_url(tag)).with_tag_ref(),
            ArchiveRev::Rev(rev) => rev.to_string(),
        };
        format!("{base}/get/{rev}.tar.gz")
    }

    fn download_rule(&self) -> &'static super::DownloadRule {
        // `pkgs/build-support/fetchbitbucket/default.nix`: `useFetchGit`; `fetchSubmodules ? false`;
        // `leaveDotGit ? false` passed to `fetchgit`, and `sparseCheckout ?
        // lib.optional (rootDir != "") rootDir`, which is `fetchgit`'s own
        // default.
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
                    CheckoutSelector::FetchLfs,
                    CheckoutSelector::RootDir,
                    CheckoutSelector::SparseCheckout,
                ],
                unset: super::UnsetCheckoutArgs {
                    leave_dot_git: Some(false),
                    sparse_checkout: None,
                    fetch_submodules: false,
                },
            }),
        }
    }
}

/// `value` as nixpkgs' `lib.strings.escapeURL` gives it: every ASCII
/// character other than `A-Z a-z 0-9 - _ . ~` percent-encoded, the rest
/// kept (`lib/strings.nix`).
fn escape_url(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii() && !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~')) {
                format!("%{:02X}", u32::from(c))
            } else {
                c.to_string()
            }
        })
        .collect()
}

impl WebForge for Bitbucket {
    fn claims_web_url(&self, domain: &str, _path: &str) -> bool {
        domain == "bitbucket.org"
    }

    /// Commits are `{owner}/{repo}/commits/{sha}` with no extension;
    /// archives are `{owner}/{repo}/get/[refs/tags/]{ref}.tar.gz`.
    fn parse_web_path(&self, path: &str) -> Option<(String, WebRef)> {
        let segments: Vec<&str> = path.split('/').collect();
        match segments[..] {
            [owner, repo, "commits", sha, ..] if !sha.is_empty() => Some((
                format!("{owner}/{repo}"),
                WebRef {
                    shape: WebShape::Commit,
                    current: sha.to_string(),
                    suffix: String::new(),
                },
            )),
            [_, _, "get", _, ..] => web_url::parse_archive(path, "/get/"),
            _ => None,
        }
    }

    fn web_path(&self, project: &str, web_ref: &WebRef, new_ref: &NewRef) -> String {
        let WebRef { shape, suffix, .. } = web_ref;
        let name = new_ref.name();
        match shape {
            WebShape::Commit => format!("{project}/commits/{name}{suffix}"),
            // `parse_web_path` reads no compare URL on Bitbucket.
            WebShape::Compare { .. } => unreachable!("a Bitbucket web URL is no compare range"),
            WebShape::Archive(form) => {
                format!("{project}/get/{}{name}{suffix}", form.prefix(new_ref))
            }
            // `parse_web_path` reads no GitHub release asset URL.
            WebShape::Release => unreachable!("a Bitbucket web URL is no GitHub release asset"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_archive_url_uses_bare_rev_without_tag() {
        assert_eq!(
            Bitbucket.archive_url("https://bitbucket.org/foo/bar", ArchiveRev::Rev("abc123")),
            "https://bitbucket.org/foo/bar/get/abc123.tar.gz"
        );
    }

    #[test]
    fn test_archive_url_names_an_escaped_tag_by_its_ref() {
        assert_eq!(
            Bitbucket.archive_url(
                "https://bitbucket.org/foo/bar",
                ArchiveRev::Tag("v1.0 rc/1")
            ),
            "https://bitbucket.org/foo/bar/get/refs/tags/v1.0%20rc%2F1.tar.gz"
        );
    }
}
