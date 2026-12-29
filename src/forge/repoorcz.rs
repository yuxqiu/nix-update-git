use crate::parser::{AttrError, ParsedAttrs};

use super::{ArchiveRev, Forge, Repo};

pub struct RepoOrCz;

impl Forge for RepoOrCz {
    fn nixpkgs_fn_name(&self) -> &'static str {
        "fetchFromRepoOrCz"
    }

    fn nullable_keys(&self) -> &'static [&'static str] {
        // `pkgs/build-support/fetchrepoorcz/default.nix` requires `rev` and
        // passes the call's other attributes to `fetchzip`, which reads none
        // of them as null.
        &[]
    }

    fn repo(&self, parsed: &ParsedAttrs) -> Result<Repo, AttrError> {
        let repo = parsed.required_string("repo")?;
        Ok(Repo::at(format!("https://repo.or.cz/{repo}.git")))
    }

    /// `https://repo.or.cz/{repo}.git/snapshot/{rev}.tar.gz`: the fetcher
    /// takes only a `rev` (`pkgs/build-support/fetchrepoorcz/default.nix`).
    fn archive_url(&self, base: &str, rev: ArchiveRev<'_>) -> String {
        format!("{base}/snapshot/{}.tar.gz", rev.name())
    }

    fn download_rule(&self) -> &'static super::DownloadRule {
        // `pkgs/build-support/fetchrepoorcz/default.nix` always uses `fetchzip`.
        &super::DownloadRule {
            strip_root: true,
            archive_overrides: &[],
            checkout: None,
        }
    }
}
