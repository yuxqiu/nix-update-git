//! URL fetchers (`fetchpatch`, `fetchTarball`): a forge web URL whose ref
//! moves to a newer tag or to what a `# follow:` directive picks, and the
//! hash of what the URL serves. The two differ only in what is hashed.

use crate::forge::WebUrl;
use crate::parser::ParsedAttrs;
use crate::remote::{HashRequest, NewRef, RefTemplate, Remote, SourceTree};
use crate::rules::derivation::Dependencies;
use crate::rules::follow::{RefPolicy, Target, VersionPolicy};
use crate::rules::plan::{self, HashFields, Plan, SourceAt};
use crate::rules::traits::{Problem, Update};
use crate::utils::PatchOptions;
use crate::utils::TarballRoot;

use super::attrs::{UrlCall, UrlSource};
use super::extract::SrcOf;
use super::kind::{FetcherKind, UrlFetcher};
use super::unreproducible::{Unreproducible, require_default};

pub(super) fn check(
    remote: &dyn Remote,
    call: &UrlCall,
    policy: &RefPolicy,
    src_of: Option<&SrcOf>,
) -> Result<Vec<Update>, Problem> {
    let UrlCall {
        source: UrlSource { fetcher, url },
        parsed,
    } = call;
    let fetcher = *fetcher;
    let web = WebUrl::parse(url);
    let moved = match moving_web_url(policy, web.as_ref(), url)? {
        Some(web) => {
            let git_url = web.git_remote_url();
            let refs = plan::refs(remote, &git_url)?;
            policy
                .target(web.current_ref(), &RefTemplate::default(), &refs, &git_url)?
                .map(|target| {
                    let new_ref = new_ref(web, &target)?;
                    let current_tag = policy.current_tag(web.current_ref(), &refs);
                    Ok((web, current_tag, target, new_ref))
                })
                .transpose()?
        }
        None => None,
    };
    let version_edit = match (src_of, &moved) {
        (Some(src_of), Some((web, current_tag, Target::Tag { name, .. }, new_ref))) => {
            version_edit(src_of, url, *current_tag, name, &web.replace_ref(new_ref))?
        }
        // The head of a branch has no version.
        _ => None,
    };
    let new_url = moved
        .filter(|(web, .., new_ref)| new_ref.name() != web.current_ref())
        .map(|(web, .., new_ref)| web.replace_ref(&new_ref));
    let edits = version_edit.into_iter().collect();
    let dependencies = src_of.and_then(|src_of| src_of.dependencies.as_ref());
    let edits = decide(
        edits,
        parsed,
        dependencies,
        fetcher,
        url,
        new_url.as_deref(),
    )?
    .finish(remote)?;
    if let Some(new_url) = &new_url
        && web.as_ref().is_some_and(WebUrl::is_release)
        && HashFields::of(FetcherKind::Url(fetcher), parsed).is_empty()
    {
        // A tag need not have the asset, and no hash is asked for that would
        // tell.
        plan::hash(remote, HashRequest::Source(tarball(new_url)))?;
    }
    Ok(edits)
}

/// The ref to write for `web` to be at `target`. The URL of a commit names
/// only a commit, and that of a release asset only a tag.
fn new_ref(web: &WebUrl, target: &Target) -> Result<NewRef, Problem> {
    match target {
        Target::Branch { .. } if web.is_release() => Err(Problem::FollowBranchUnsupported {
            on: "the URL of a release asset".to_string(),
        }),
        _ if web.is_commit() => Ok(NewRef::Commit(target.sha().to_string())),
        _ => Ok(target.in_place_of(web.current_ref())),
    }
}

/// The edit moving the version of the derivation `src_of` with its URL `url`,
/// whose ref moves to `tag` in `new_url`, from the tag `current` if any, if it has one that
/// moves ([`DerivationVersion::at_tag`]).
///
/// [`DerivationVersion::at_tag`]: crate::rules::derivation::DerivationVersion::at_tag
fn version_edit(
    src_of: &SrcOf,
    url: &str,
    current: Option<&str>,
    tag: &str,
    new_url: &str,
) -> Result<Option<Update>, Problem> {
    let Some(version) = &src_of.version else {
        return Ok(None);
    };
    let new_version =
        version
            .at_tag(current, tag)
            .map_err(|_| Problem::SrcMovesWithoutVersion {
                from: url.to_string(),
                to: new_url.to_string(),
                function: src_of.function.to_string(),
            })?;
    Ok(new_version.map(|new| version.edit(src_of.function, &new)))
}

/// The web URL whose ref may move under `policy`, or `None` when nothing
/// moves: the call is pinned, or the URL names no version. A `# follow:`
/// on a URL that is no known forge's web URL is a problem.
fn moving_web_url<'a>(
    policy: &RefPolicy,
    web: Option<&'a WebUrl>,
    url: &str,
) -> Result<Option<&'a WebUrl>, Problem> {
    match policy {
        RefPolicy::Version(VersionPolicy::Pinned) => Ok(None),
        RefPolicy::Follow(_) => web.map(Some).ok_or_else(|| Problem::FollowUnrecognizedUrl {
            url: url.to_string(),
        }),
        RefPolicy::Version(VersionPolicy::Latest) => Ok(web.filter(|web| web.is_version_ref())),
    }
}

/// The edits once the URL has moved to `new_url` (or stayed): `edits`, the
/// URL, and the hash when it went stale or is empty; the same for the hash of
/// `dependencies`, those of the derivation the call is the `src` of. A patch
/// whose hash is needed but cannot be computed here is
/// `Problem::HashNotReproducible`.
fn decide(
    mut edits: Vec<Update>,
    parsed: &ParsedAttrs,
    dependencies: Option<&Dependencies>,
    fetcher: UrlFetcher,
    url: &str,
    new_url: Option<&str>,
) -> Result<Plan, Problem> {
    let kind = FetcherKind::Url(fetcher);
    if let Some(new_url) = new_url {
        let (_, range) = parsed
            .written("url")
            .ok_or_else(|| Problem::UrlListNotRewritable {
                url: url.to_string(),
                new_url: new_url.to_string(),
            })?;
        edits.push(Update::string_literal(kind.name(), "url", new_url, range));
    }
    let current = (!url.is_empty()).then_some(url);
    let at = new_url.map_or(SourceAt::Current(current), SourceAt::Moved);
    let plan = Plan::new(
        edits,
        HashFields::of(kind, parsed),
        url,
        at,
        |at| match fetcher {
            UrlFetcher::FetchTarball => Ok(HashRequest::Source(tarball(at))),
            UrlFetcher::FetchPatch => patch_options(parsed).map(|options| HashRequest::Patch {
                url: at.to_string(),
                options,
            }),
        },
    )?;
    let Some(dependencies) = dependencies else {
        return Ok(plan);
    };
    dependencies.plan(plan, url, at, |at| match fetcher {
        UrlFetcher::FetchTarball => Ok(tarball(at)),
        UrlFetcher::FetchPatch => Err(Unreproducible::PatchSource),
    })
}

/// The tarball at `url`, as `builtins.fetchTarball` unpacks it.
fn tarball(url: &str) -> SourceTree {
    SourceTree::Tarball {
        url: url.to_string(),
        root: TarballRoot::StrippedIfOneDirectory,
    }
}

/// The options `fetchpatch` applies to the patch, after checking the
/// attributes that change what it hashes in a way this tool does not
/// reproduce.
// nixpkgs `pkgs/build-support/fetchurl/default.nix`: `postFetch ? ""`,
// `curlOpts ? ""`, `curlOptsList ? [ ]`, `netrcPhase ? null`,
// `netrcImpureEnvVars ? [ ]`, `recursiveHash ? false`, `executable ? false`
// (either makes `outputHashMode` recursive), `showURLs ? false`;
// `fetchpatch/default.nix`: `decode ? "cat"`, `stripLen ? 0`, `revert ?
// false`. `HashFields` refuses `sha1`, `sha512` and `outputHashAlgo`.
fn patch_options(parsed: &ParsedAttrs) -> Result<PatchOptions, Unreproducible> {
    require_default(parsed, "postFetch", ParsedAttrs::string, &"")?;
    require_default(parsed, "curlOpts", ParsedAttrs::string, &"")?;
    require_default(
        parsed,
        "curlOptsList",
        ParsedAttrs::string_list,
        &Vec::new(),
    )?;
    if parsed.string("netrcPhase")?.is_some() {
        return Err(Unreproducible::Sets("netrcPhase"));
    }
    require_default(
        parsed,
        "netrcImpureEnvVars",
        ParsedAttrs::string_list,
        &Vec::new(),
    )?;
    require_default(parsed, "recursiveHash", ParsedAttrs::bool, &false)?;
    require_default(parsed, "executable", ParsedAttrs::bool, &false)?;
    require_default(parsed, "showURLs", ParsedAttrs::bool, &false)?;

    if let Some(decode) = parsed.string("decode")?
        && decode != "cat"
    {
        return Err(Unreproducible::Decode(decode.to_string()));
    }
    Ok(PatchOptions {
        strip_len: parsed.int("stripLen")?.unwrap_or(0),
        relative: parsed.string("relative")?.map(str::to_string),
        extra_prefix: parsed.string("extraPrefix")?.map(str::to_string),
        excludes: parsed.string_list("excludes")?.unwrap_or_default(),
        includes: parsed.string_list("includes")?.unwrap_or_default(),
        hunks: parsed.int_list("hunks")?.unwrap_or_default(),
        revert: parsed.bool("revert")?.unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::AttrError;
    use crate::rules::fetcher::extract::{FetcherCall, try_extract_call};
    use crate::rules::plan::test_support::{
        FixedRemote, NEW_NIX32, NEW_SRI, apply_node, edit, labels, refs,
    };

    /// The edits `check` makes to the first call of `name` in `source` when
    /// its repository has `remote`'s refs.
    fn check(
        source: &str,
        name: &str,
        remote: &FixedRemote,
    ) -> Result<Vec<(String, String)>, Problem> {
        let call = try_extract_call(
            &apply_node(source, name),
            &["mkDerivation", "buildRustPackage"],
        )
        .unwrap()?;
        let FetcherCall::Url(call, policy, src_of) = &call else {
            panic!("{name} is not a URL fetcher");
        };
        super::check(remote, call, policy, src_of.as_ref()).map(|edits| labels(&edits))
    }

    const SHA: &str = "1111111111111111111111111111111111111111";
    const COMMIT_URL: &str =
        "https://github.com/o/r/commit/0000000000000000000000000000000000000000.patch";

    fn new_commit_url() -> String {
        format!("https://github.com/o/r/commit/{}.patch", "a".repeat(40))
    }

    #[test]
    fn a_newer_tag_moves_an_archive_url_and_rehashes_the_tarball() {
        let remote = FixedRemote::new(refs(&[("v1.0.0", SHA), ("v1.2.0", SHA)]));
        let edits = check(
            r#"fetchTarball { url = "https://github.com/o/r/archive/v1.0.0.tar.gz"; sha256 = "old"; }"#,
            "fetchTarball",
            &remote,
        )
        .unwrap();
        let new_url = "https://github.com/o/r/archive/v1.2.0.tar.gz";
        assert_eq!(
            edits,
            [
                edit("fetchTarball.url", new_url),
                edit("fetchTarball.sha256", NEW_NIX32)
            ]
        );
        assert_eq!(
            remote.asked(),
            [HashRequest::Source(SourceTree::Tarball {
                url: new_url.to_string(),
                root: TarballRoot::StrippedIfOneDirectory
            })]
        );
    }

    #[test]
    fn an_archive_naming_its_ref_as_a_tag_keeps_doing_so_for_a_newer_tag() {
        let remote = FixedRemote::new(refs(&[("v1.0.0", SHA), ("v1.2.0", SHA)]));
        let edits = check(
            r#"fetchTarball { url = "https://github.com/o/r/archive/refs/tags/v1.0.0.tar.gz"; sha256 = "old"; }"#,
            "fetchTarball",
            &remote,
        )
        .unwrap();
        assert_eq!(
            edits[0],
            edit(
                "fetchTarball.url",
                "https://github.com/o/r/archive/refs/tags/v1.2.0.tar.gz"
            )
        );
    }

    #[test]
    fn follow_writes_the_commit_of_an_archive_naming_a_tag_bare() {
        let remote = FixedRemote::new(refs(&[]));
        let edits = check(
            r#"fetchTarball { # follow:branch main
                url = "https://github.com/o/r/archive/refs/tags/v1.0.0.tar.gz"; sha256 = "old"; }"#,
            "fetchTarball",
            &remote,
        )
        .unwrap();
        let new_url = format!("https://github.com/o/r/archive/{}.tar.gz", "a".repeat(40));
        assert_eq!(
            edits,
            [
                edit("fetchTarball.url", &new_url),
                edit("fetchTarball.sha256", NEW_NIX32)
            ]
        );
        assert_eq!(
            remote.asked(),
            [HashRequest::Source(SourceTree::Tarball {
                url: new_url,
                root: TarballRoot::StrippedIfOneDirectory
            })]
        );
    }

    #[test]
    fn a_commit_url_follows_a_tag_by_its_commit() {
        let sha = "b".repeat(40);
        let remote = FixedRemote::new(refs(&[("v1.0.0", &sha)]));
        let edits = check(
            r#"fetchpatch { # follow:semver ^1
                url = "https://github.com/o/r/commit/289a68ba.patch"; }"#,
            "fetchpatch",
            &remote,
        )
        .unwrap();
        let new_url = format!("https://github.com/o/r/commit/{sha}.patch");
        assert_eq!(edits, [edit("fetchpatch.url", &new_url)]);
    }

    #[test]
    fn follow_moves_a_commit_url_and_rehashes_the_patch() {
        let remote = FixedRemote::new(refs(&[]));
        let edits = check(
            &format!(
                r#"fetchpatch {{ # follow:branch main
                    url = "{COMMIT_URL}"; hash = "sha256-old"; stripLen = 1; }}"#
            ),
            "fetchpatch",
            &remote,
        )
        .unwrap();
        assert_eq!(
            edits,
            [
                edit("fetchpatch.url", &new_commit_url()),
                edit("fetchpatch.hash", NEW_SRI)
            ]
        );
        assert!(matches!(
            &remote.asked()[..],
            [HashRequest::Patch { url, options }] if *url == new_commit_url() && options.strip_len == 1
        ));
    }

    fn not_a(key: &str, expected: &'static str) -> Unreproducible {
        Unreproducible::Unreadable(AttrError::NotA {
            key: key.to_string(),
            expected,
        })
    }

    #[test]
    fn a_moved_patch_whose_hash_cannot_be_computed_is_a_problem() {
        for (attribute, reason) in [
            (r#"postFetch = "rm x";"#, Unreproducible::Sets("postFetch")),
            (
                r#"curlOptsList = [ "${x}" ];"#,
                Unreproducible::Unreadable(AttrError::NotLiteral("curlOptsList".to_string())),
            ),
            ("showURLs = true;", Unreproducible::Sets("showURLs")),
            (
                r#"decode = "base64 -d";"#,
                Unreproducible::Decode("base64 -d".to_string()),
            ),
            (
                "excludes = [ 5 ];",
                not_a("excludes", "list of plain strings"),
            ),
            (
                "inherit postFetch;",
                Unreproducible::Unreadable(AttrError::NotLiteral("postFetch".to_string())),
            ),
            (
                "inherit stripLen;",
                Unreproducible::Unreadable(AttrError::NotLiteral("stripLen".to_string())),
            ),
            (
                "stripLen = -1;",
                Unreproducible::Unreadable(AttrError::NotLiteral("stripLen".to_string())),
            ),
            (r#"netrcPhase = "";"#, Unreproducible::Sets("netrcPhase")),
            (
                "excludes = [ dir ];",
                Unreproducible::Unreadable(AttrError::NotLiteral("excludes".to_string())),
            ),
        ] {
            let result = check(
                &format!(
                    r#"fetchpatch {{ # follow:branch main
                        url = "{COMMIT_URL}"; hash = "sha256-old"; {attribute} }}"#
                ),
                "fetchpatch",
                &FixedRemote::new(refs(&[])),
            );
            assert!(
                matches!(&result, Err(Problem::HashNotReproducible { reason: r, .. }) if *r == reason),
                "{attribute}"
            );
        }
    }

    #[test]
    fn an_empty_hash_that_cannot_be_computed_is_a_problem() {
        let remote = FixedRemote::new(refs(&[]));
        let result = check(
            &format!(
                r#"fetchpatch {{ # pin
                    url = "{COMMIT_URL}"; hash = ""; postFetch = "rm x"; }}"#
            ),
            "fetchpatch",
            &remote,
        );
        assert!(matches!(
            result,
            Err(Problem::HashNotReproducible {
                reason: Unreproducible::Sets("postFetch"),
                ..
            })
        ));
        assert_eq!(remote.asked(), []);
    }

    #[test]
    fn an_inherited_hash_of_a_moving_url_is_a_problem() {
        let remote = FixedRemote::new(refs(&[("v1.0.0", SHA), ("v1.2.0", SHA)]));
        let result = check(
            r#"fetchTarball { url = "https://github.com/o/r/archive/v1.0.0.tar.gz"; inherit sha256; }"#,
            "fetchTarball",
            &remote,
        );
        assert!(matches!(result, Err(Problem::HashNotLiteral { .. })));
        assert_eq!(remote.asked(), []);
    }

    #[test]
    fn an_empty_hash_of_an_empty_url_is_a_problem() {
        let result = check(
            r#"fetchTarball { url = ""; sha256 = ""; }"#,
            "fetchTarball",
            &FixedRemote::new(refs(&[])),
        );
        assert!(matches!(result, Err(Problem::NothingToHash { .. })));
    }

    #[test]
    fn a_moved_url_listed_in_urls_is_a_problem() {
        let result = check(
            &format!(
                r#"fetchpatch {{ # follow:branch main
                    urls = [ "{COMMIT_URL}" ]; hash = "sha256-old"; }}"#
            ),
            "fetchpatch",
            &FixedRemote::new(refs(&[])),
        );
        assert!(matches!(result, Err(Problem::UrlListNotRewritable { .. })));
    }

    #[test]
    fn follow_on_an_unrecognized_url_is_a_problem() {
        let result = check(
            r#"fetchTarball { # follow:branch main
                url = "https://example.org/dist/r.tar.gz"; sha256 = "old"; }"#,
            "fetchTarball",
            &FixedRemote::new(refs(&[])),
        );
        assert!(matches!(result, Err(Problem::FollowUnrecognizedUrl { .. })));
    }

    #[test]
    fn an_unrecognized_url_without_follow_is_left_alone() {
        let remote = FixedRemote::new(refs(&[("v9.0", SHA)]));
        let edits = check(
            r#"fetchTarball { url = "https://example.org/dist/r-1.0.tar.gz"; sha256 = "old"; }"#,
            "fetchTarball",
            &remote,
        )
        .unwrap();
        assert_eq!(edits, []);
        assert_eq!(remote.asked(), []);
    }

    fn tarball_src(version: &str, tag: &str, comment: &str) -> String {
        format!(
            r#"stdenv.mkDerivation rec {{ {comment}
  version = "{version}";
  src = fetchTarball {{ url = "https://github.com/o/r/archive/{tag}.tar.gz"; sha256 = "old"; }};
}}"#
        )
    }

    #[test]
    fn a_url_at_a_derivation_src_moves_the_version_it_names() {
        for (version, old_tag, new_tag, new_version) in [
            ("3.0.0", "3.0.0", "4.0.0", "4.0.0"),
            ("3.0.0", "v3.0.0", "v4.0.0", "4.0.0"),
        ] {
            let remote = FixedRemote::new(refs(&[(old_tag, SHA), (new_tag, SHA)]));
            let edits = check(&tarball_src(version, old_tag, ""), "fetchTarball", &remote).unwrap();
            assert_eq!(
                edits,
                [
                    edit("mkDerivation.version", new_version),
                    edit(
                        "fetchTarball.url",
                        &format!("https://github.com/o/r/archive/{new_tag}.tar.gz")
                    ),
                    edit("fetchTarball.sha256", NEW_NIX32),
                ],
                "{old_tag}"
            );
        }
    }

    #[test]
    fn a_url_at_a_derivation_src_moves_the_dependency_hash() {
        let source = r#"buildRustPackage {
  version = "1.0.0";
  src = fetchTarball { url = "https://github.com/o/r/archive/v1.0.0.tar.gz"; sha256 = "old"; };
  cargoHash = "sha256-old";
}"#;
        let remote = FixedRemote::new(refs(&[("v1.2.0", SHA)]));
        assert_eq!(
            check(source, "fetchTarball", &remote).unwrap(),
            [
                edit("buildRustPackage.version", "1.2.0"),
                edit(
                    "fetchTarball.url",
                    "https://github.com/o/r/archive/v1.2.0.tar.gz"
                ),
                edit("fetchTarball.sha256", NEW_NIX32),
                edit("buildRustPackage.cargoHash", NEW_SRI),
            ]
        );
        assert!(matches!(
            &remote.asked()[..],
            [HashRequest::Dependencies { src, .. }, HashRequest::Source(source)] if src == source
        ));
    }

    #[test]
    fn a_url_at_a_derivation_src_leaves_a_version_that_names_another_ref() {
        let remote = FixedRemote::new(refs(&[("v3.0.0", SHA), ("v4.0.0", SHA)]));
        for comment in ["", "# follow:semver ^4"] {
            assert_eq!(
                check(
                    &tarball_src("unstable-2024", "v3.0.0", comment),
                    "fetchTarball",
                    &remote,
                )
                .unwrap(),
                [
                    edit(
                        "fetchTarball.url",
                        "https://github.com/o/r/archive/v4.0.0.tar.gz"
                    ),
                    edit("fetchTarball.sha256", NEW_NIX32),
                ]
            );
        }
    }

    #[test]
    fn a_pinned_derivation_keeps_its_url_src() {
        let remote = FixedRemote::new(refs(&[("3.0.0", SHA), ("4.0.0", SHA)]));
        let edits = check(
            &tarball_src("3.0.0", "3.0.0", "# pin"),
            "fetchTarball",
            &remote,
        )
        .unwrap();
        assert_eq!(edits, []);
    }

    #[test]
    fn a_newer_tag_moves_a_github_release_tarball_url_and_rehashes_it() {
        let remote = FixedRemote::new(refs(&[("v1.2.0", SHA), ("v1.3.0", SHA)]));
        let edits = check(
            r#"fetchTarball { url = "https://github.com/o/r/releases/download/v1.2.0/pkg-1.2.0.tar.gz"; sha256 = "old"; }"#,
            "fetchTarball",
            &remote,
        )
        .unwrap();
        let new_url = "https://github.com/o/r/releases/download/v1.3.0/pkg-1.3.0.tar.gz";
        assert_eq!(
            edits,
            [
                edit("fetchTarball.url", new_url),
                edit("fetchTarball.sha256", NEW_NIX32)
            ]
        );
        assert_eq!(
            remote.asked(),
            [HashRequest::Source(SourceTree::Tarball {
                url: new_url.to_string(),
                root: TarballRoot::StrippedIfOneDirectory
            })]
        );
    }

    #[test]
    fn a_github_release_url_at_a_derivation_src_moves_the_version_it_names() {
        let source = r#"buildRustPackage {
  version = "1.2.0";
  src = fetchTarball { url = "https://github.com/o/r/releases/download/v1.2.0/pkg-1.2.0.tar.gz"; hash = "sha256-old"; };
  cargoHash = "sha256-old-deps";
}"#;
        let remote = FixedRemote::new(refs(&[("v1.2.0", SHA), ("v1.3.0", SHA)]));
        assert_eq!(
            check(source, "fetchTarball", &remote).unwrap(),
            [
                edit("buildRustPackage.version", "1.3.0"),
                edit(
                    "fetchTarball.url",
                    "https://github.com/o/r/releases/download/v1.3.0/pkg-1.3.0.tar.gz"
                ),
                edit("fetchTarball.hash", NEW_SRI),
                edit("buildRustPackage.cargoHash", NEW_SRI),
            ]
        );
    }

    #[test]
    fn a_version_with_dots_moves_with_a_tag_with_underscores() {
        let source = r#"mkDerivation {
  version = "8.5.0";
  src = fetchTarball { url = "https://github.com/o/r/releases/download/r-8_5_0/r-8.5.0.tar.gz"; sha256 = "old"; };
}"#;
        let remote = FixedRemote::new(refs(&[("r-8_6_0", SHA)]));
        assert_eq!(
            check(source, "fetchTarball", &remote).unwrap(),
            [
                edit("mkDerivation.version", "8.6.0"),
                edit(
                    "fetchTarball.url",
                    "https://github.com/o/r/releases/download/r-8_6_0/r-8.6.0.tar.gz"
                ),
                edit("fetchTarball.sha256", NEW_NIX32),
            ]
        );
    }

    #[test]
    fn follow_moves_a_github_release_url_to_a_tag() {
        for directive in ["semver ^1.0", "regex v1\\..*"] {
            let source = format!(
                r#"fetchTarball {{ # follow:{directive}
                    url = "https://github.com/o/r/releases/download/v1.2.0/pkg-1.2.0.tar.gz"; sha256 = "old"; }}"#
            );
            let remote = FixedRemote::new(refs(&[("v1.3.0", SHA), ("v2.0.0", SHA)]));
            assert_eq!(
                check(&source, "fetchTarball", &remote).unwrap(),
                [
                    edit(
                        "fetchTarball.url",
                        "https://github.com/o/r/releases/download/v1.3.0/pkg-1.3.0.tar.gz"
                    ),
                    edit("fetchTarball.sha256", NEW_NIX32)
                ],
                "{directive}"
            );
        }
    }

    #[test]
    fn a_release_url_without_a_hash_moves_only_to_an_asset_that_is_fetched() {
        let remote = FixedRemote::new(refs(&[("v1.3.0", SHA)]));
        let edits = check(
            r#"fetchTarball { url = "https://github.com/o/r/releases/download/v1.2.0/pkg.tar.gz"; }"#,
            "fetchTarball",
            &remote,
        )
        .unwrap();
        let new_url = "https://github.com/o/r/releases/download/v1.3.0/pkg.tar.gz";
        assert_eq!(edits, [edit("fetchTarball.url", new_url)]);
        assert_eq!(remote.asked(), [HashRequest::Source(tarball(new_url))]);
    }

    #[test]
    fn a_github_release_url_follows_no_branch() {
        let remote = FixedRemote::new(refs(&[("v1.3.0", SHA)]));
        let result = check(
            r#"fetchTarball { # follow:branch main
                url = "https://github.com/o/r/releases/download/v1.2.0/pkg-1.2.0.tar.gz"; sha256 = "old"; }"#,
            "fetchTarball",
            &remote,
        );
        assert!(
            matches!(&result, Err(Problem::FollowBranchUnsupported { .. })),
            "{result:?}"
        );
        assert_eq!(remote.asked(), []);
    }

    #[test]
    fn pin_beats_follow_on_a_github_release_url_and_fills_an_empty_hash() {
        let source = r#"fetchTarball { # pin
            url = "https://github.com/o/r/releases/download/v1.2.0/source.tar.gz"; # follow:branch main
            sha256 = ""; }"#;
        let remote = FixedRemote::new(refs(&[("v1.3.0", SHA)]));
        let edits = check(source, "fetchTarball", &remote).unwrap();
        assert_eq!(edits, [edit("fetchTarball.sha256", NEW_NIX32)]);
        let asked = remote.asked();
        assert!(matches!(
            &asked[..],
            [HashRequest::Source(SourceTree::Tarball { url, .. })]
                if url == "https://github.com/o/r/releases/download/v1.2.0/source.tar.gz"
        ));
    }
}
