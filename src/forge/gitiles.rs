use crate::parser::{AttrError, ParsedAttrs};

use super::{ArchiveRev, Forge, Repo};

/// `fetchFromGitiles` is url-keyed rather than owner/repo-keyed (any
/// Gitiles-compatible host already works without a registry entry per
/// host), but it participates in the same git-vs-tarball dispatch and
/// tarball-hashing machinery as the owner/repo forges, so it's still a
/// `Forge`.
pub struct Gitiles;

impl Forge for Gitiles {
    fn nixpkgs_fn_name(&self) -> &'static str {
        "fetchFromGitiles"
    }

    fn nullable_keys(&self) -> &'static [&'static str] {
        // `pkgs/build-support/fetchgitiles/default.nix`: `tag ? null`, `rev ?
        // null`; it passes the call's other attributes to `fetchzip`, which
        // reads none of them as null.
        &["tag", "rev"]
    }

    fn repo(&self, parsed: &ParsedAttrs) -> Result<Repo, AttrError> {
        Ok(Repo::at(parsed.required_string("url")?.to_string()))
    }

    /// `{url}/+archive/{realrev}.tar.gz`
    /// (`pkgs/build-support/fetchgitiles/default.nix`: `realrev`).
    fn archive_url(&self, base: &str, rev: ArchiveRev<'_>) -> String {
        format!("{base}/+archive/{}.tar.gz", rev.with_tag_ref())
    }

    fn download_rule(&self) -> &'static super::DownloadRule {
        // `pkgs/build-support/fetchgitiles/default.nix` always uses `fetchzip`,
        // with `stripRoot = false` unless the call says otherwise.
        &super::DownloadRule {
            strip_root: false,
            archive_overrides: &[],
            checkout: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_archive_url_names_a_tag_by_its_ref() {
        let url = "https://gerrit.googlesource.com/git-repo";
        assert_eq!(
            Gitiles.archive_url(url, ArchiveRev::Rev("abc123")),
            "https://gerrit.googlesource.com/git-repo/+archive/abc123.tar.gz"
        );
        assert_eq!(
            Gitiles.archive_url(url, ArchiveRev::Tag("v1.0.0")),
            "https://gerrit.googlesource.com/git-repo/+archive/refs/tags/v1.0.0.tar.gz"
        );
    }
}
