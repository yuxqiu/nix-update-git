//! What to ask the remote for to hash a git fetcher's source at a rev: the
//! forge's archive (a tarball) when the fetcher downloads one, otherwise a
//! git checkout with the fetcher's options.

use nix_prefetch_git::PrefetchArgs;

use crate::forge::{ArchiveRev, CheckoutRule, DownloadRule, Forge, UnsetCheckoutArgs};
use crate::parser::{AttrError, ParsedAttrs};
use crate::remote::HashRequest;
use crate::rules::traits::Problem;
use crate::utils::TarballRoot;

use super::RefKey;
use super::attrs::GitCall;
use super::kind::GitFetcher;
use super::unreproducible::{Unreproducible, require_default};

/// The hash request for the source of `call` at `rev`: the forge's archive
/// when the fetcher downloads one, else a git checkout. An attribute that
/// changes what nixpkgs hashes on that path, set to other than its default
/// or to a value that cannot be read, is `Problem::HashNotReproducible`.
pub fn hash_request(call: &GitCall, rev: &str) -> Result<HashRequest, Problem> {
    let GitCall { source, parsed } = call;
    let (fetcher, repo) = (source.fetcher, &source.repo);
    let git_url = &repo.git_url;
    let not_reproducible = |reason| Problem::HashNotReproducible {
        url: git_url.clone(),
        reason,
    };
    let download = match fetcher {
        GitFetcher::Forge(forge) => {
            Download::of(forge, parsed).map_err(|error| not_reproducible(error.into()))?
        }
        GitFetcher::FetchGit => Download::Checkout(UnsetCheckoutArgs::FETCHGIT),
        // `FetcherKind::hash_keys` is empty for `builtins.fetchGit` and its
        // `narHash` is in `uncomputed_hash_keys`, so `Plan::new` writes no
        // hash or refuses before asking for one (tests in `git.rs`:
        // `follow_writes_the_branch_head_into_rev_of_builtins_fetch_git`,
        // `a_nar_hash_of_builtins_fetch_git_is_a_problem_when_the_ref_moves`).
        GitFetcher::BuiltinsFetchGit => {
            unreachable!("no plan asks for the hash of a builtins.fetchGit source")
        }
    };
    match download {
        Download::Archive(forge) => {
            let root = archive_root(parsed, forge.download_rule()).map_err(not_reproducible)?;
            let rev = match source.ref_attr.as_ref().map(|ref_attr| ref_attr.key) {
                Some(RefKey::Tag) => ArchiveRev::Tag(rev),
                _ => ArchiveRev::Rev(rev),
            };
            Ok(HashRequest::Tarball {
                url: forge.archive_url(&repo.archive_base, rev),
                root,
            })
        }
        Download::Checkout(unset) => checkout_args(unset, parsed, git_url, rev)
            .map(HashRequest::Git)
            .map_err(not_reproducible),
    }
}

/// How nixpkgs downloads the source.
enum Download {
    /// `fetchzip` on the forge's archive, as its `DownloadRule` says.
    Archive(&'static dyn Forge),
    /// `fetchgit`, given these for the attributes the call does not set.
    Checkout(UnsetCheckoutArgs),
}

impl Download {
    /// The download of a call of `forge`, as its `DownloadRule` says.
    fn of(forge: &'static dyn Forge, parsed: &ParsedAttrs) -> Result<Self, AttrError> {
        if let Some(CheckoutRule { selectors, unset }) = &forge.download_rule().checkout {
            for selector in *selectors {
                if selector.is_set(parsed)? {
                    return Ok(Self::Checkout(*unset));
                }
            }
        }
        Ok(Self::Archive(forge))
    }
}

/// The `stripRoot` `fetchzip` unpacks the archive with (`default` unless
/// the call sets one), after checking the attributes that change what it
/// hashes in a way this tool does not reproduce, but for those the forge's
/// fetcher replaces (`DownloadRule::archive_overrides`).
// nixpkgs `pkgs/build-support/fetchzip/default.nix`: `postFetch ? ""`,
// `extraPostFetch ? ""` (run after `postFetch`, with a warning),
// `extension ? null` (any `extension` is refused).
fn archive_root(parsed: &ParsedAttrs, rule: &DownloadRule) -> Result<TarballRoot, Unreproducible> {
    let checked = |key: &str| !rule.archive_overrides.contains(&key);
    if checked("postFetch") {
        require_default(parsed, "postFetch", ParsedAttrs::string, &"")?;
    }
    require_default(parsed, "extraPostFetch", ParsedAttrs::string, &"")?;
    if checked("extension") && parsed.string("extension")?.is_some() {
        return Err(Unreproducible::Sets("extension"));
    }
    Ok(if parsed.bool("stripRoot")?.unwrap_or(rule.strip_root) {
        TarballRoot::Stripped
    } else {
        TarballRoot::Kept
    })
}

/// The `nix-prefetch-git` arguments of the checkout, after checking the
/// attributes that change what `fetchgit` hashes in a way it does not
/// reproduce, and those nixpkgs refuses together.
// nixpkgs `pkgs/build-support/fetchgit/default.nix`: `preFetch ? ""` (run
// before the checkout), `postFetch ? ""`, `postCheckout ? ""`, `fetchTags ?
// false`, `deepClone ? false`, `fetchLFS ? false`, `gitConfigFile ?
// config.gitConfigFile` (any is refused: the
// default is the nixpkgs config's); `sparseCheckout` defaults to
// `[ rootDir ]` and `nonConeMode` to `rootDir != ""`; it asserts
// `nonConeMode -> sparseCheckout != [ ]`, and `rootDir != "" ->
// !leaveDotGit` when `leaveDotGit` is given. A `null` `leaveDotGit` reaches
// `fetchgit` as `null` from every forge (GitHub's `fetchZipNullableArgs`,
// Bitbucket's `passthruAttrs`, GitLab's `inherit`), which reads it as its
// default.
fn checkout_args(
    unset: UnsetCheckoutArgs,
    parsed: &ParsedAttrs,
    git_url: &str,
    rev: &str,
) -> Result<PrefetchArgs, Unreproducible> {
    require_default(parsed, "preFetch", ParsedAttrs::string, &"")?;
    require_default(parsed, "postFetch", ParsedAttrs::string, &"")?;
    require_default(parsed, "postCheckout", ParsedAttrs::string, &"")?;
    require_default(parsed, "fetchTags", ParsedAttrs::bool, &false)?;
    if parsed.get("gitConfigFile").is_some() {
        return Err(Unreproducible::Sets("gitConfigFile"));
    }
    let root_dir = parsed
        .string("rootDir")?
        .filter(|root_dir| !root_dir.is_empty())
        .map(str::to_string);
    let unset_sparse_checkout = || {
        unset.sparse_checkout.map_or_else(
            || root_dir.iter().cloned().collect(),
            |dirs| dirs.iter().map(|dir| (*dir).to_string()).collect(),
        )
    };
    let sparse_checkout = parsed
        .string_list("sparseCheckout")?
        .unwrap_or_else(unset_sparse_checkout);
    let set_non_cone_mode = parsed.bool("nonConeMode")?;
    let non_cone_mode = set_non_cone_mode.unwrap_or_else(|| root_dir.is_some());
    if non_cone_mode && sparse_checkout.is_empty() {
        return Err(Unreproducible::NixpkgsRejects(match set_non_cone_mode {
            Some(_) => "nonConeMode without a sparseCheckout",
            None => "rootDir without a sparseCheckout",
        }));
    }
    let leave_dot_git = if parsed.is_null("leaveDotGit") {
        None
    } else {
        parsed.bool("leaveDotGit")?.or(unset.leave_dot_git)
    };
    if root_dir.is_some() && leave_dot_git == Some(true) {
        return Err(Unreproducible::NixpkgsRejects("leaveDotGit with rootDir"));
    }
    Ok(PrefetchArgs {
        url: git_url.to_string(),
        rev: rev.to_string(),
        fetch_submodules: parsed
            .bool("fetchSubmodules")?
            .unwrap_or(unset.fetch_submodules),
        deep_clone: parsed.bool("deepClone")?.unwrap_or(false),
        leave_dot_git,
        fetch_lfs: parsed.bool("fetchLFS")?.unwrap_or(false),
        branch_name: parsed.string("branchName")?.map(str::to_string),
        root_dir,
        sparse_checkout,
        non_cone_mode,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::{NixFile, Scope};
    use crate::rules::fetcher::kind::FetcherKind;
    use crate::rules::fetcher::read_git_call;

    fn kind(fn_name: &str) -> GitFetcher {
        match FetcherKind::from_name(fn_name) {
            Some(FetcherKind::Git(fetcher)) => fetcher,
            _ => panic!("{fn_name} is not a git fetcher"),
        }
    }

    /// The hash request of a call of `fetcher` with argument `attrs`, at
    /// `rev`, from the repository it names.
    fn request(fetcher: &str, attrs: &str, rev: &str) -> Result<HashRequest, Problem> {
        let root = NixFile::parse(attrs).unwrap().root_node();
        let attr_set = root
            .traverse()
            .find(|n| n.kind() == rnix::SyntaxKind::NODE_ATTR_SET)
            .unwrap();
        let call = read_git_call(kind(fetcher), &attr_set, &Scope::default())
            .expect("a readable call")
            .expect("a call this tool reads");
        hash_request(&call, rev)
    }

    fn tarball(fetcher: &str, attrs: &str, rev: &str) -> (String, TarballRoot) {
        match request(fetcher, attrs, rev).unwrap() {
            HashRequest::Tarball { url, root } => (url, root),
            other => panic!("expected a tarball, got {other:?}"),
        }
    }

    fn is_archive(fetcher: &str, attrs: &str) -> bool {
        matches!(
            request(fetcher, attrs, "v1"),
            Ok(HashRequest::Tarball { .. })
        )
    }

    fn checkout(fetcher: &str, attrs: &str) -> PrefetchArgs {
        match request(fetcher, attrs, "v1").unwrap() {
            HashRequest::Git(args) => args,
            other => panic!("expected a git checkout, got {other:?}"),
        }
    }

    /// Why `request` refuses the call.
    fn refusal(fetcher: &str, attrs: &str) -> Option<Unreproducible> {
        match request(fetcher, attrs, "v1") {
            Err(Problem::HashNotReproducible { reason, .. }) => Some(reason),
            _ => None,
        }
    }

    const GH: &str = r#"owner = "o"; repo = "r";"#;
    const GIT: &str = r#"url = "https://example.com/r";"#;

    #[test]
    fn an_archive_is_named_by_tag_or_rev_as_the_call_does() {
        assert_eq!(
            tarball(
                "fetchFromGitHub",
                &format!(r#"{{ {GH} tag = "v1.0.0"; }}"#),
                "v2.0.0"
            )
            .0,
            "https://github.com/o/r/archive/refs/tags/v2.0.0.tar.gz"
        );
        assert_eq!(
            tarball(
                "fetchFromGitHub",
                &format!(r#"{{ {GH} rev = "v1.0.0"; }}"#),
                "v2.0.0"
            )
            .0,
            "https://github.com/o/r/archive/v2.0.0.tar.gz"
        );
        assert_eq!(
            tarball(
                "fetchFromGitiles",
                r#"{ url = "https://g.example/repo"; tag = "v1.0.0"; }"#,
                "v2.0.0"
            )
            .0,
            "https://g.example/repo/+archive/refs/tags/v2.0.0.tar.gz"
        );
    }

    #[test]
    fn fetchgit_is_hashed_as_a_git_checkout() {
        let args = checkout(
            "fetchgit",
            &format!(r#"{{ {GIT} rootDir = ""; fetchSubmodules = false; }}"#),
        );
        assert_eq!(args.url, "https://example.com/r");
        assert_eq!(args.rev, "v1");
        assert!(!args.fetch_submodules);
        assert_eq!(args.root_dir, None);
        assert!(args.sparse_checkout.is_empty());
        assert!(!args.non_cone_mode);
    }

    #[test]
    fn submodules_default_to_what_the_fetcher_does() {
        assert!(checkout("fetchgit", &format!("{{ {GIT} }}")).fetch_submodules);
        assert!(
            !checkout(
                "fetchFromGitHub",
                &format!("{{ {GH} forceFetchGit = true; }}")
            )
            .fetch_submodules
        );
    }

    #[test]
    fn a_forge_is_hashed_from_its_archive_unless_an_attribute_asks_for_a_checkout() {
        assert!(is_archive("fetchFromGitHub", &format!("{{ {GH} }}")));
        for key in [
            "forceFetchGit",
            "leaveDotGit",
            "deepClone",
            "fetchLFS",
            "fetchSubmodules",
        ] {
            assert!(
                !is_archive("fetchFromGitHub", &format!("{{ {GH} {key} = true; }}")),
                "{key}"
            );
        }
        assert!(!is_archive(
            "fetchFromGitHub",
            &format!(r#"{{ {GH} rootDir = "sub"; }}"#)
        ));
        assert!(is_archive(
            "fetchFromGitHub",
            &format!(r#"{{ {GH} rootDir = ""; }}"#)
        ));
        assert!(is_archive(
            "fetchFromGitHub",
            &format!(r#"{{ {GH} postCheckout = ""; }}"#)
        ));
    }

    #[test]
    fn an_archive_attribute_the_forge_replaces_is_no_problem() {
        assert_eq!(
            refusal(
                "fetchFromGitHub",
                &format!(r#"{{ {GH} extension = "zip"; }}"#)
            ),
            None
        );
        assert_eq!(
            refusal(
                "fetchFromSourcehut",
                &format!(r#"{{ {GH} postFetch = "rm x"; }}"#)
            ),
            None
        );
        assert_eq!(
            refusal(
                "fetchFromSourcehut",
                &format!(r#"{{ {GH} fetchSubmodules = true; postFetch = "rm x"; }}"#)
            ),
            Some(Unreproducible::Sets("postFetch"))
        );
    }

    #[test]
    fn an_attribute_changing_what_nixpkgs_hashes_on_either_path_is_a_problem() {
        for (key, value) in [
            ("postFetch", "rm -r docs"),
            ("postCheckout", "git describe > VERSION"),
        ] {
            for (fetcher, location) in [("fetchFromGitHub", GH), ("fetchgit", GIT)] {
                assert_eq!(
                    refusal(fetcher, &format!(r#"{{ {location} {key} = "{value}"; }}"#)),
                    Some(Unreproducible::Sets(key)),
                    "{fetcher}"
                );
            }
        }
    }

    #[test]
    fn an_archive_attribute_is_a_problem_only_for_an_archive() {
        assert_eq!(
            refusal(
                "fetchFromGitLab",
                &format!(r#"{{ {GH} extension = "zip"; }}"#)
            ),
            Some(Unreproducible::Sets("extension"))
        );
        assert_eq!(
            refusal("fetchgit", &format!(r#"{{ {GIT} extension = "zip"; }}"#)),
            None
        );
        assert_eq!(
            refusal(
                "fetchFromGitHub",
                &format!(r#"{{ {GH} extraPostFetch = "rm -rf $out/docs"; }}"#)
            ),
            Some(Unreproducible::Sets("extraPostFetch"))
        );
    }

    #[test]
    fn an_archive_unpacks_with_the_call_or_forge_strip_root() {
        let gitiles = r#"url = "https://g.example/r";"#;
        let root = |fetcher: &str, attrs: String| tarball(fetcher, &attrs, "v1").1;
        assert_eq!(
            root("fetchFromGitHub", format!("{{ {GH} }}")),
            TarballRoot::Stripped
        );
        assert_eq!(
            root("fetchFromGitiles", format!("{{ {gitiles} }}")),
            TarballRoot::Kept
        );
        assert_eq!(
            root("fetchFromGitHub", format!("{{ {GH} stripRoot = false; }}")),
            TarballRoot::Kept
        );
        assert_eq!(
            root(
                "fetchFromGitiles",
                format!("{{ {gitiles} stripRoot = true; }}")
            ),
            TarballRoot::Stripped
        );
    }

    #[test]
    fn null_is_unset_only_where_the_fetcher_takes_it_as_the_default() {
        assert!(is_archive(
            "fetchFromGitHub",
            &format!("{{ {GH} sparseCheckout = null; leaveDotGit = null; }}")
        ));
        assert_eq!(
            refusal(
                "fetchFromGitHub",
                &format!("{{ {GH} fetchSubmodules = null; }}")
            ),
            Some(Unreproducible::Unreadable(AttrError::Null(
                "fetchSubmodules".to_string()
            )))
        );
        assert_eq!(
            refusal(
                "fetchFromGitLab",
                &format!("{{ {GH} sparseCheckout = null; }}")
            ),
            Some(Unreproducible::Unreadable(AttrError::Null(
                "sparseCheckout".to_string()
            )))
        );
        assert!(is_archive(
            "fetchFromBitbucket",
            &format!("{{ {GH} leaveDotGit = null; }}")
        ));
        assert!(
            checkout(
                "fetchgit",
                &format!("{{ {GIT} sparseCheckout = null; branchName = null; }}")
            )
            .sparse_checkout
            .is_empty()
        );
        assert_eq!(
            refusal("fetchgit", &format!("{{ {GIT} fetchSubmodules = null; }}")),
            Some(Unreproducible::Unreadable(AttrError::Null(
                "fetchSubmodules".to_string()
            )))
        );
    }

    #[test]
    fn root_dir_checks_out_itself_in_non_cone_mode() {
        let args = checkout("fetchgit", &format!(r#"{{ {GIT} rootDir = "src"; }}"#));
        assert_eq!(args.root_dir.as_deref(), Some("src"));
        assert_eq!(args.sparse_checkout, ["src"]);
        assert!(args.non_cone_mode);
        let args = checkout(
            "fetchgit",
            &format!(r#"{{ {GIT} rootDir = "src"; sparseCheckout = [ "src/core" ]; }}"#),
        );
        assert_eq!(args.sparse_checkout, ["src/core"]);
        assert!(args.non_cone_mode);
        let args = checkout(
            "fetchgit",
            &format!(r#"{{ {GIT} sparseCheckout = [ "docs" ]; nonConeMode = true; }}"#),
        );
        assert!(args.non_cone_mode);
    }

    #[test]
    fn combinations_nixpkgs_rejects_are_a_problem() {
        assert_eq!(
            refusal(
                "fetchgit",
                &format!(r#"{{ {GIT} rootDir = "src"; sparseCheckout = [ ]; }}"#)
            ),
            Some(Unreproducible::NixpkgsRejects(
                "rootDir without a sparseCheckout"
            ))
        );
        assert_eq!(
            refusal("fetchgit", &format!("{{ {GIT} nonConeMode = true; }}")),
            Some(Unreproducible::NixpkgsRejects(
                "nonConeMode without a sparseCheckout"
            ))
        );
        assert_eq!(
            refusal(
                "fetchgit",
                &format!(r#"{{ {GIT} rootDir = "src"; leaveDotGit = true; }}"#)
            ),
            Some(Unreproducible::NixpkgsRejects("leaveDotGit with rootDir"))
        );
    }

    #[test]
    fn a_checkout_attribute_is_a_problem_only_for_a_checkout() {
        for (attribute, key) in [
            ("fetchTags = true;", "fetchTags"),
            (r#"preFetch = "export X=1";"#, "preFetch"),
            ("gitConfigFile = ./gitconfig;", "gitConfigFile"),
        ] {
            assert_eq!(
                refusal("fetchgit", &format!("{{ {GIT} {attribute} }}")),
                Some(Unreproducible::Sets(key)),
                "{attribute}"
            );
        }
        assert_eq!(
            refusal("fetchFromGitHub", &format!("{{ {GH} fetchTags = true; }}")),
            None
        );
        assert_eq!(
            refusal(
                "fetchFromGitHub",
                &format!("{{ {GH} nonConeMode = true; }}")
            ),
            None
        );
    }

    #[test]
    fn an_attribute_at_its_default_changes_nothing() {
        assert!(is_archive(
            "fetchFromGitHub",
            &format!(r#"{{ {GH} postFetch = ""; stripRoot = true; }}"#)
        ));
        assert!(matches!(
            request(
                "fetchgit",
                &format!(
                    r#"{{ {GIT} postCheckout = ""; fetchTags = false; nonConeMode = false; }}"#
                ),
                "v1"
            ),
            Ok(HashRequest::Git(_))
        ));
    }

    #[test]
    fn an_option_that_cannot_be_read_is_a_problem() {
        for key in [
            "fetchSubmodules",
            "forceFetchGit",
            "rootDir",
            "sparseCheckout",
            "postCheckout",
        ] {
            assert_eq!(
                refusal("fetchFromGitHub", &format!("{{ {GH} {key} = x; }}")),
                Some(Unreproducible::Unreadable(AttrError::NotLiteral(
                    key.to_string()
                ))),
                "{key}"
            );
        }
        assert_eq!(
            refusal(
                "fetchFromGitHub",
                &format!(r#"{{ {GH} deepClone = "yes"; }}"#)
            ),
            Some(Unreproducible::Unreadable(AttrError::NotA {
                key: "deepClone".to_string(),
                expected: "bool"
            }))
        );
        // On GitLab `fetchLFS` selects nothing: an archive never reads it.
        assert!(is_archive(
            "fetchFromGitLab",
            &format!("{{ {GH} fetchLFS = x; }}")
        ));
    }

    #[test]
    fn each_forge_checks_out_by_its_own_nixpkgs_rule() {
        let gitiles = r#"url = "https://g.example/r";"#;
        assert!(is_archive(
            "fetchFromGitLab",
            &format!("{{ {GH} fetchLFS = true; }}")
        ));
        assert!(is_archive(
            "fetchFromGitLab",
            &format!(r#"{{ {GH} rootDir = "sub"; }}"#)
        ));
        assert!(is_archive(
            "fetchFromGitLab",
            &format!(r#"{{ {GH} postCheckout = "x"; }}"#)
        ));
        assert!(!is_archive(
            "fetchFromGitLab",
            &format!("{{ {GH} deepClone = true; }}")
        ));
        assert!(is_archive(
            "fetchFromBitbucket",
            &format!(r#"{{ {GH} postCheckout = "x"; }}"#)
        ));
        assert!(!is_archive(
            "fetchFromBitbucket",
            &format!("{{ {GH} fetchLFS = true; }}")
        ));
        assert!(is_archive(
            "fetchFromSourcehut",
            &format!("{{ {GH} leaveDotGit = true; }}")
        ));
        assert!(!is_archive(
            "fetchFromSourcehut",
            &format!("{{ {GH} fetchSubmodules = true; }}")
        ));
        assert!(is_archive(
            "fetchFromGitiles",
            &format!(r#"{{ {gitiles} rootDir = "sub"; forceFetchGit = true; }}"#)
        ));
        assert!(!is_archive(
            "fetchFromGitHub",
            &format!("{{ {GH} fetchLFS = true; }}")
        ));
    }

    #[test]
    fn gitlab_and_bitbucket_check_out_without_dot_git_unless_asked() {
        for (fetcher, expected) in [
            ("fetchFromGitLab", Some(false)),
            ("fetchFromBitbucket", Some(false)),
            ("fetchFromGitHub", None),
        ] {
            let attrs = format!("{{ {GH} deepClone = true; }}");
            assert_eq!(
                checkout(fetcher, &attrs).leave_dot_git,
                expected,
                "{fetcher}"
            );
            let attrs = format!("{{ {GH} deepClone = true; leaveDotGit = true; }}");
            assert_eq!(
                checkout(fetcher, &attrs).leave_dot_git,
                Some(true),
                "{fetcher}"
            );
        }
    }

    #[test]
    fn a_null_leave_dot_git_is_fetchgit_s_default() {
        let attrs = format!("{{ {GH} deepClone = true; leaveDotGit = null; }}");
        assert_eq!(checkout("fetchFromBitbucket", &attrs).leave_dot_git, None);
        assert_eq!(checkout("fetchFromGitHub", &attrs).leave_dot_git, None);
    }

    #[test]
    fn a_gitlab_root_dir_needs_a_sparse_checkout() {
        assert_eq!(
            refusal(
                "fetchFromGitLab",
                &format!(r#"{{ {GH} rootDir = "src"; deepClone = true; }}"#)
            ),
            Some(Unreproducible::NixpkgsRejects(
                "rootDir without a sparseCheckout"
            ))
        );
        let args = checkout(
            "fetchFromGitLab",
            &format!(r#"{{ {GH} rootDir = "src"; sparseCheckout = [ "src" ]; }}"#),
        );
        assert_eq!(args.root_dir.as_deref(), Some("src"));
        assert_eq!(args.leave_dot_git, Some(false));
        let args = checkout(
            "fetchFromBitbucket",
            &format!(r#"{{ {GH} rootDir = "src"; }}"#),
        );
        assert_eq!(args.sparse_checkout, ["src"]);
    }

    #[test]
    fn a_gitlab_archive_is_its_api_archive_of_the_project() {
        let attrs = r#"{ owner = "o"; repo = "r"; group = "g"; protocol = "http"; domain = "gl.example"; tag = "v1"; }"#;
        assert_eq!(
            tarball("fetchFromGitLab", attrs, "v2").0,
            "http://gl.example/api/v4/projects/g%2Fo%2Fr/repository/archive.tar.gz?sha=refs%2Ftags%2Fv2"
        );
    }
}
