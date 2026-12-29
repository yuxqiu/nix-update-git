use crate::parser::{AttrError, ParsedAttrs};

use super::{ArchiveRev, Forge, Repo};

pub struct Forgejo;

impl Forge for Forgejo {
    fn nixpkgs_fn_name(&self) -> &'static str {
        "fetchFromForgejo"
    }

    fn nullable_keys(&self) -> &'static [&'static str] {
        // `fetchFromForgejo = fetchFromGitea` (`pkgs/top-level/all-packages.nix`),
        // which calls `fetchFromGitHub` with `githubBase = domain`.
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
