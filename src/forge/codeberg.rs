use crate::parser::{AttrError, ParsedAttrs};

use super::{ArchiveRev, Forge, Repo};

pub struct Codeberg;

impl Forge for Codeberg {
    fn nixpkgs_fn_name(&self) -> &'static str {
        "fetchFromCodeberg"
    }

    fn nullable_keys(&self) -> &'static [&'static str] {
        // `fetchFromCodeberg` calls `fetchFromGitea`, which calls
        // `fetchFromGitHub` (`pkgs/build-support/fetchcodeberg/default.nix`).
        super::GITHUB_NULLABLE
    }

    fn repo(&self, parsed: &ParsedAttrs) -> Result<Repo, AttrError> {
        // `pkgs/build-support/fetchcodeberg/default.nix`: `domain =
        // "codeberg.org"` unless the call sets one; `fetchFromGitea` passes it
        // as `githubBase`.
        let domain = parsed.string("domain")?.unwrap_or("codeberg.org");
        super::github_url(domain, parsed)
    }

    fn archive_url(&self, base: &str, rev: ArchiveRev<'_>) -> String {
        super::github_archive_url(base, rev)
    }

    fn download_rule(&self) -> &'static super::DownloadRule {
        &super::GITHUB_DOWNLOAD
    }
}
