use crate::forge::{self, Forge, Repo};
use crate::parser::{AttrError, ParsedAttrs};

/// A fetcher this tool reads: one that checks out a git repository at a
/// ref, or one that downloads a URL.
#[derive(Clone, Copy)]
pub enum FetcherKind {
    Git(GitFetcher),
    Url(UrlFetcher),
}

/// A fetcher of a git repository at a ref: a registered forge's
/// `fetchFrom<Name>`, `fetchgit`, or `builtins.fetchGit`. See `crate::forge`
/// for why the last two are not forges.
#[derive(Clone, Copy)]
pub enum GitFetcher {
    Forge(&'static dyn Forge),
    FetchGit,
    BuiltinsFetchGit,
}

/// A fetcher of a URL: `fetchpatch` or `fetchTarball`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlFetcher {
    FetchPatch,
    FetchTarball,
}

impl FetcherKind {
    /// The fetcher a function named `short_name` (the last component of its
    /// path, see `NixNode::apply_function_short_name`) is.
    #[must_use]
    pub fn from_name(short_name: &str) -> Option<Self> {
        match short_name {
            "fetchgit" | "fetchgitPrivate" => Some(Self::Git(GitFetcher::FetchGit)),
            "fetchGit" => Some(Self::Git(GitFetcher::BuiltinsFetchGit)),
            "fetchpatch" => Some(Self::Url(UrlFetcher::FetchPatch)),
            "fetchTarball" => Some(Self::Url(UrlFetcher::FetchTarball)),
            _ => {
                forge::find_by_fn_name(short_name).map(|forge| Self::Git(GitFetcher::Forge(forge)))
            }
        }
    }

    /// The fetcher's name as edit labels show it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Git(fetcher) => fetcher.name(),
            Self::Url(UrlFetcher::FetchPatch) => "fetchpatch",
            Self::Url(UrlFetcher::FetchTarball) => "fetchTarball",
        }
    }

    /// The attributes for which the fetcher takes `null` as its default.
    #[must_use]
    pub fn nullable_keys(self) -> &'static [&'static str] {
        match self {
            Self::Git(GitFetcher::Forge(forge)) => forge.nullable_keys(),
            Self::Git(GitFetcher::FetchGit) => forge::FETCHGIT_NULLABLE,
            // `builtins.fetchGit` and `builtins.fetchTarball` take no `null`.
            Self::Git(GitFetcher::BuiltinsFetchGit) | Self::Url(UrlFetcher::FetchTarball) => &[],
            // `pkgs/build-support/fetchpatch/default.nix`: `relative ? null`,
            // `extraPrefix ? null`; `pkgs/build-support/fetchurl/default.nix`:
            // `netrcPhase ? null`.
            Self::Url(UrlFetcher::FetchPatch) => &["relative", "extraPrefix", "netrcPhase"],
        }
    }

    /// The hash attributes the fetcher takes, each written from the same
    /// NAR hash.
    // nixpkgs: `fetchgit` takes `hash`, `sha256` and `outputHash`
    // (`pkgs/build-support/fetchgit/default.nix`), and so does `fetchurl`,
    // which `fetchzip` and `fetchpatch` download with
    // (`pkgs/build-support/fetchurl/default.nix`); every `fetchFrom*` passes
    // them on to one of the two. `builtins.fetchGit` takes none of these
    // (its `narHash` is in `uncomputed_hash_keys`); `fetchTarball` reads
    // `sha256`, and `hash` as nixpkgs' wrapper does.
    #[must_use]
    pub const fn hash_keys(self) -> &'static [&'static str] {
        match self {
            Self::Git(GitFetcher::BuiltinsFetchGit) => &[],
            Self::Git(_) | Self::Url(UrlFetcher::FetchPatch) => &["hash", "sha256", "outputHash"],
            Self::Url(UrlFetcher::FetchTarball) => &["hash", "sha256"],
        }
    }

    /// The hash attributes the fetcher checks that this tool does not
    /// compute.
    // nixpkgs `pkgs/build-support/fetchurl/default.nix`: `sha1 ? ""`, `sha512
    // ? ""`, read by every fetcher that may download with `fetchurl` (every
    // `fetchFrom*`, through `fetchzip`, and `fetchpatch`). Nix's
    // `builtins.fetchGit` checks `narHash` against the NAR hash of the
    // tree it fetches ("NAR hash mismatch in input").
    #[must_use]
    pub const fn uncomputed_hash_keys(self) -> &'static [&'static str] {
        match self {
            Self::Git(GitFetcher::Forge(_)) | Self::Url(UrlFetcher::FetchPatch) => {
                &["sha1", "sha512"]
            }
            Self::Git(GitFetcher::BuiltinsFetchGit) => &["narHash"],
            Self::Git(GitFetcher::FetchGit) | Self::Url(UrlFetcher::FetchTarball) => &[],
        }
    }
}

impl GitFetcher {
    /// The fetcher's name as edit labels show it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Forge(forge) => forge.nixpkgs_fn_name(),
            Self::FetchGit => "fetchgit",
            Self::BuiltinsFetchGit => "builtins.fetchGit",
        }
    }

    /// The repository the call names.
    ///
    /// # Errors
    ///
    /// As [`Forge::repo`]; for `fetchgit` and `builtins.fetchGit`, when
    /// `url` is unset or not a string.
    pub fn repo(self, parsed: &ParsedAttrs) -> Result<Repo, AttrError> {
        match self {
            Self::Forge(forge) => forge.repo(parsed),
            Self::FetchGit | Self::BuiltinsFetchGit => {
                Ok(Repo::at(parsed.required_string("url")?.to_string()))
            }
        }
    }
}

impl UrlFetcher {
    /// The URL the call downloads: `url`, or the first of `urls`.
    ///
    /// # Errors
    ///
    /// When neither names a URL, or one is not a string (a list of them
    /// for `urls`).
    pub fn url(parsed: &ParsedAttrs) -> Result<String, AttrError> {
        match parsed.string("url")? {
            Some(url) => Ok(url.to_string()),
            None => parsed
                .string_list("urls")?
                .and_then(|urls| urls.into_iter().next())
                .ok_or_else(|| AttrError::Unset("url".to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::fetcher::attrs::UrlSource;

    fn git(fn_name: &str) -> GitFetcher {
        match FetcherKind::from_name(fn_name) {
            Some(FetcherKind::Git(fetcher)) => fetcher,
            _ => panic!("{fn_name} is not a git fetcher"),
        }
    }

    #[test]
    fn test_fetcher_kind_from_name() {
        for (short_name, name) in [
            ("fetchFromGitHub", Some("fetchFromGitHub")),
            ("fetchFromGitLab", Some("fetchFromGitLab")),
            ("fetchgit", Some("fetchgit")),
            ("fetchgitPrivate", Some("fetchgit")),
            ("fetchGit", Some("builtins.fetchGit")),
            ("fetchpatch", Some("fetchpatch")),
            ("fetchTarball", Some("fetchTarball")),
            ("unknown", None),
        ] {
            assert_eq!(
                FetcherKind::from_name(short_name).map(FetcherKind::name),
                name,
                "{short_name}"
            );
        }
    }

    #[test]
    fn each_git_fetcher_builds_its_repository_url() {
        for (fetcher, attrs, url) in [
            (
                "fetchFromGitHub",
                r#"{ owner = "NixOS"; repo = "nixpkgs"; }"#,
                "https://github.com/NixOS/nixpkgs",
            ),
            (
                "fetchFromGitLab",
                r#"{ owner = "foo"; repo = "bar"; }"#,
                "https://gitlab.com/foo/bar",
            ),
            (
                "fetchFromGitea",
                r#"{ domain = "gitea.example.com"; owner = "foo"; repo = "bar"; }"#,
                "https://gitea.example.com/foo/bar",
            ),
            (
                "fetchFromCodeberg",
                r#"{ owner = "foo"; repo = "bar"; }"#,
                "https://codeberg.org/foo/bar",
            ),
            (
                "fetchFromSourcehut",
                r#"{ owner = "~sirhc"; repo = "repo"; }"#,
                "https://git.sr.ht/~sirhc/repo",
            ),
            (
                "fetchFromSourcehut",
                r#"{ owner = "sirhc"; repo = "repo"; }"#,
                "https://git.sr.ht/sirhc/repo",
            ),
            (
                "fetchFromSourcehut",
                r#"{ owner = "~sirhc"; repo = "repo"; domain = "custom.sr.ht"; vc = "git"; }"#,
                "https://git.custom.sr.ht/~sirhc/repo",
            ),
            (
                "fetchFromRepoOrCz",
                r#"{ repo = "testrepo"; }"#,
                "https://repo.or.cz/testrepo.git",
            ),
            (
                "fetchFromGitiles",
                r#"{ url = "https://android.googlesource.com/platform/manifest"; }"#,
                "https://android.googlesource.com/platform/manifest",
            ),
            (
                "fetchFromBitbucket",
                r#"{ owner = "testowner"; repo = "testrepo"; }"#,
                "https://bitbucket.org/testowner/testrepo",
            ),
            (
                "fetchgit",
                r#"{ url = "https://example.com/repo.git"; }"#,
                "https://example.com/repo.git",
            ),
            (
                "fetchGit",
                r#"{ url = "https://example.com/repo.git"; }"#,
                "https://example.com/repo.git",
            ),
        ] {
            let parsed = ParsedAttrs::of(attrs);
            assert_eq!(
                git(fetcher).repo(&parsed).map(|repo| repo.git_url),
                Ok(url.to_string()),
                "{fetcher} {attrs}"
            );
        }
    }

    #[test]
    fn a_git_fetcher_is_shown_under_its_url_without_the_scheme() {
        let parsed =
            ParsedAttrs::of(r#"{ owner = "o"; repo = "r"; githubBase = "github.example.com"; }"#);
        assert_eq!(
            git("fetchFromGitHub")
                .repo(&parsed)
                .unwrap()
                .display_target(),
            "github.example.com/o/r"
        );
    }

    fn patch_display(url: &str) -> String {
        UrlSource {
            fetcher: UrlFetcher::FetchPatch,
            url: url.to_string(),
        }
        .display_target()
    }

    #[test]
    fn test_fetchpatch_display_target_uses_domain_project_for_recognized_host() {
        assert_eq!(
            patch_display("https://github.com/owner/repo/commit/abc123.patch"),
            "github.com/owner/repo"
        );
    }

    #[test]
    fn test_fetchpatch_display_target_falls_back_to_raw_url_for_unrecognized_host() {
        // A self-hosted or unrecognized URL is still shown as the hunk's
        // context.
        assert_eq!(
            patch_display("https://patches.example.internal/some/weird/path.patch"),
            "patches.example.internal/some/weird/path.patch"
        );
    }
}
