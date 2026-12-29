use crate::parser::{AttrError, ParsedAttrs};

use super::{ArchiveRev, Forge, Repo, WebForge};

/// Also covers self-hosted Gitea-compatible instances that aren't Codeberg
/// or Forgejo specifically (those get their own `Forge` impls only because
/// they have distinct nixpkgs fetcher function names).
pub struct Gitea;

impl Forge for Gitea {
    fn nixpkgs_fn_name(&self) -> &'static str {
        "fetchFromGitea"
    }

    fn nullable_keys(&self) -> &'static [&'static str] {
        // `fetchFromGitea` calls `fetchFromGitHub` with `githubBase = domain`
        // (`pkgs/build-support/fetchgitea/default.nix`).
        super::GITHUB_NULLABLE
    }

    fn repo(&self, parsed: &ParsedAttrs) -> Result<Repo, AttrError> {
        super::github_url(parsed.required_string("domain")?, parsed)
    }

    fn archive_url(&self, base: &str, rev: ArchiveRev<'_>) -> String {
        super::github_archive_url(base, rev)
    }

    fn download_rule(&self) -> &'static super::DownloadRule {
        &super::GITHUB_DOWNLOAD
    }
}

/// Claims every host no other web forge claims, so it covers Forgejo,
/// Codeberg and other Gitea-compatible hosts.
impl WebForge for Gitea {
    fn claims_web_url(&self, _domain: &str, _path: &str) -> bool {
        true
    }
}
