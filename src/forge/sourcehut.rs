use crate::parser::{AttrError, ParsedAttrs};

use super::{ArchiveRev, Forge, Repo, WebForge};

pub struct SourceHut;

impl Forge for SourceHut {
    fn nixpkgs_fn_name(&self) -> &'static str {
        "fetchFromSourcehut"
    }

    fn nullable_keys(&self) -> &'static [&'static str] {
        // `pkgs/build-support/fetchsourcehut/default.nix` passes the call's
        // other attributes on to `fetchgit` as written.
        super::FETCHGIT_NULLABLE
    }

    /// `vc ? "git"` (`pkgs/build-support/fetchsourcehut/default.nix`);
    /// `vc = "hg"` fetches a Mercurial repository with `fetchhg`.
    fn fetches_git(&self, parsed: &ParsedAttrs) -> Result<bool, AttrError> {
        Ok(parsed.string("vc")?.is_none_or(|vc| vc == "git"))
    }

    /// `https://git.{domain}/{owner}/{repo}`, `owner` as written
    /// (`pkgs/build-support/fetchsourcehut/default.nix`: `domain ? "sr.ht"`,
    /// `urlFor`).
    fn repo(&self, parsed: &ParsedAttrs) -> Result<Repo, AttrError> {
        let owner = parsed.required_string("owner")?;
        let repo = parsed.required_string("repo")?;
        let domain = parsed.string("domain")?.unwrap_or("sr.ht");
        Ok(Repo::at(format!("https://git.{domain}/{owner}/{repo}")))
    }

    /// `{baseUrl}/archive/{tag or rev}.tar.gz`, the tag bare
    /// (`pkgs/build-support/fetchsourcehut/default.nix`: `rev'`).
    fn archive_url(&self, base: &str, rev: ArchiveRev<'_>) -> String {
        format!("{base}/archive/{}.tar.gz", rev.name())
    }

    fn download_rule(&self) -> &'static super::DownloadRule {
        // `pkgs/build-support/fetchsourcehut/default.nix`: `fetcher = if
        // fetchSubmodules then vc else "zip"`; the call's other attributes
        // reach `fetchgit` as written.
        // The `zip` case sets `postFetch` after the call's attributes
        // (empty for git).
        use super::{CheckoutRule, CheckoutSelector, DownloadRule};
        &DownloadRule {
            strip_root: true,
            archive_overrides: &["postFetch"],
            checkout: Some(CheckoutRule {
                selectors: &[CheckoutSelector::FetchSubmodules],
                unset: super::UnsetCheckoutArgs::WITHOUT_SUBMODULES,
            }),
        }
    }
}

impl WebForge for SourceHut {
    fn claims_web_url(&self, domain: &str, path: &str) -> bool {
        domain.ends_with(".sr.ht") && path.starts_with('~')
    }
}
