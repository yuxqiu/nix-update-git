use crate::parser::{AttrError, ParsedAttrs};

use super::{ArchiveRev, Forge, Repo, WebForge, WebRef, web_url};

pub struct GitHub;

impl Forge for GitHub {
    fn nixpkgs_fn_name(&self) -> &'static str {
        "fetchFromGitHub"
    }

    fn nullable_keys(&self) -> &'static [&'static str] {
        super::GITHUB_NULLABLE
    }

    fn repo(&self, parsed: &ParsedAttrs) -> Result<Repo, AttrError> {
        // `pkgs/build-support/fetchgithub/default.nix`: `githubBase ? "github.com"`.
        let base = parsed.string("githubBase")?.unwrap_or("github.com");
        super::github_url(base, parsed)
    }

    fn archive_url(&self, base: &str, rev: ArchiveRev<'_>) -> String {
        super::github_archive_url(base, rev)
    }

    fn download_rule(&self) -> &'static super::DownloadRule {
        // `pkgs/build-support/fetchgithub/default.nix`, `fetchZipDefaults`.
        &super::GITHUB_DOWNLOAD
    }
}

impl WebForge for GitHub {
    fn claims_web_url(&self, domain: &str, _path: &str) -> bool {
        domain == "github.com"
    }

    /// The shared shapes, and release assets.
    fn parse_web_path(&self, path: &str) -> Option<(String, WebRef)> {
        web_url::parse_release(path).or_else(|| web_url::parse_shared_shapes(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_git_url_defaults_to_github_com() {
        let parsed = ParsedAttrs::of(r#"{ owner = "NixOS"; repo = "nixpkgs"; }"#);
        assert_eq!(
            GitHub.repo(&parsed).map(|repo| repo.git_url),
            Ok("https://github.com/NixOS/nixpkgs".to_string())
        );
    }

    #[test]
    fn test_git_url_honors_custom_github_base() {
        let parsed = ParsedAttrs::of(
            r#"{ owner = "NixOS"; repo = "nixpkgs"; githubBase = "github.example.com"; }"#,
        );
        assert_eq!(
            GitHub.repo(&parsed).map(|repo| repo.git_url),
            Ok("https://github.example.com/NixOS/nixpkgs".to_string())
        );
    }

    #[test]
    fn test_archive_url_names_a_tag_by_its_ref() {
        let git_url = "https://github.example.com/NixOS/nixpkgs";
        assert_eq!(
            GitHub.archive_url(git_url, ArchiveRev::Tag("v1.0.0")),
            "https://github.example.com/NixOS/nixpkgs/archive/refs/tags/v1.0.0.tar.gz"
        );
        assert_eq!(
            GitHub.archive_url(git_url, ArchiveRev::Rev("abc")),
            "https://github.example.com/NixOS/nixpkgs/archive/abc.tar.gz"
        );
    }
}
