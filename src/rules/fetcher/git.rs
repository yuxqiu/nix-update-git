//! Git fetchers (`fetchFromGitHub` and the other forges, `fetchgit`,
//! `builtins.fetchGit`): a ref attribute that moves to a newer tag or to
//! what a `# follow:` directive picks, and the hash of the source at that
//! ref.

use crate::remote::{HashRequest, NewRef, Remote};
use crate::rules::follow::{RefPolicy, Target, VersionPolicy};
use crate::rules::plan::{self, HashFields, Plan, SourceAt};
use crate::rules::traits::{Problem, Update};
use crate::utils::VersionDetector;

use super::attrs::GitCall;
use super::hashing::source_tree;
use super::kind::{FetcherKind, GitFetcher};
use super::{RefKey, WrittenRef, is_commit_hash};

impl GitCall {
    /// The edit moving the call's ref attribute `written` to `new_ref`.
    pub(crate) fn ref_edit(&self, written: &WrittenRef, new_ref: &str) -> Update {
        Update::string_literal(
            self.source.fetcher.name(),
            written.key.attr(),
            new_ref,
            written.range,
        )
    }

    /// The ref to write in place of `written` for the call to be at `target`.
    /// `tag` names only a tag, and the `rev` of `builtins.fetchGit` only a
    /// commit. Its `ref` names a branch and never moves: Nix prefixes
    /// `refs/heads/` to a `ref` not starting with `refs/`, so a commit or a
    /// bare tag name there fails to fetch from a remote ("Failed to fetch git
    /// repository", checked with Nix 2.35.6 over `git://`).
    pub(crate) fn new_ref(&self, written: &WrittenRef, target: &Target) -> Result<NewRef, Problem> {
        let fetcher = self.source.fetcher;
        let (Target::Tag { sha, .. } | Target::Branch { sha, .. }) = target;
        match (written.key, target) {
            (RefKey::Ref, _) => Err(self.no_written_ref()),
            (RefKey::Tag, Target::Branch { .. }) => Err(Problem::FollowBranchUnsupported {
                on: format!("the `tag` of a {} call", fetcher.name()),
            }),
            (RefKey::Rev, _) if matches!(fetcher, GitFetcher::BuiltinsFetchGit) => {
                Ok(NewRef::Commit(sha.clone()))
            }
            (RefKey::Tag | RefKey::Rev, _) => Ok(target.in_place_of(&written.value)),
        }
    }

    /// The problem of a `# follow:` on this call when it has no ref an edit
    /// can replace.
    pub(crate) fn no_written_ref(&self) -> Problem {
        Problem::FollowWithoutRef {
            git_url: self.source.repo.git_url.clone(),
            fetcher: self.source.fetcher.name().to_string(),
        }
    }

    /// The plan writing `edits` to the call, and its hash where `at` says
    /// the source is (see [`Plan::new`]).
    pub(crate) fn plan(&self, edits: Vec<Update>, at: SourceAt<'_>) -> Result<Plan, Problem> {
        let fetcher = self.source.fetcher;
        Plan::new(
            edits,
            HashFields::of(FetcherKind::Git(fetcher), &self.parsed),
            &self.source.repo.git_url,
            at,
            |rev| source_tree(self, rev).map(HashRequest::Source),
        )
    }
}

pub(super) fn check(
    remote: &dyn Remote,
    call: &GitCall,
    policy: &RefPolicy,
) -> Result<Vec<Update>, Problem> {
    let git_url = &call.source.repo.git_url;
    let written = call.source.ref_attr.as_ref().and_then(WrittenRef::of);
    let moving = moving_ref(policy, written.as_ref(), call)?;
    let new_ref = match moving {
        Some(current) => {
            let refs = plan::refs(remote, git_url)?;
            policy
                .target(&current.value, &refs, git_url)?
                .map(|target| call.new_ref(current, &target))
                .transpose()?
                .filter(|new_ref| new_ref.name() != current.value)
        }
        None => None,
    };
    let moved = moving.zip(new_ref);
    let edits = moved
        .iter()
        .map(|(written, new_ref)| call.ref_edit(written, new_ref.name()))
        .collect();
    let at = match &moved {
        Some((_, new_ref)) => SourceAt::Moved(new_ref.name()),
        None => SourceAt::Current(written.as_ref().and_then(WrittenRef::current)),
    };
    call.plan(edits, at)?.finish(remote)
}

/// The ref attribute that may move under `policy`, or `None` when nothing
/// moves: the call is pinned, or its ref is no version (a commit or a
/// branch) and no `# follow:` picks another. A `# follow:` on a call with no
/// ref written out is a problem.
fn moving_ref<'a>(
    policy: &RefPolicy,
    written: Option<&'a WrittenRef>,
    call: &GitCall,
) -> Result<Option<&'a WrittenRef>, Problem> {
    match policy {
        RefPolicy::Version(VersionPolicy::Pinned) => Ok(None),
        RefPolicy::Follow(_) => written.map(Some).ok_or_else(|| call.no_written_ref()),
        RefPolicy::Version(VersionPolicy::Latest) => {
            Ok(written.filter(|written| match written.key {
                RefKey::Tag => true,
                RefKey::Rev => {
                    !is_commit_hash(&written.value) && VersionDetector::is_version(&written.value)
                }
                RefKey::Ref => false,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::parser::AttrError;
    use crate::remote::{HashRequest, SourceTree};
    use crate::rules::fetcher::Unreproducible;
    use crate::rules::fetcher::extract::{FetcherCall, try_extract_call};
    use crate::rules::plan::test_support::{FixedRemote, NEW_SRI, apply_node, edit, labels, refs};
    use crate::rules::traits::Problem;
    use crate::utils::TarballRoot;

    const SHA: &str = "1111111111111111111111111111111111111111";

    /// The edits `check` makes to the first call of `name` in `source` when
    /// its repository has `remote`'s refs.
    fn check(
        source: &str,
        name: &str,
        remote: &FixedRemote,
    ) -> Result<Vec<(String, String)>, Problem> {
        let call = try_extract_call(&apply_node(source, name), &[]).unwrap()?;
        let FetcherCall::Git(call, policy) = &call else {
            panic!("{name} is not a git fetcher");
        };
        super::check(remote, call, policy).map(|edits| labels(&edits))
    }

    #[test]
    fn a_newer_tag_moves_the_tag_and_rehashes_the_archive() {
        let remote = FixedRemote::new(refs(&[("v1.0.0", SHA), ("v1.1.0", SHA)]));
        let edits = check(
            r#"fetchFromGitHub { owner = "o"; repo = "r"; tag = "v1.0.0"; hash = "sha256-old"; }"#,
            "fetchFromGitHub",
            &remote,
        )
        .unwrap();
        assert_eq!(
            edits,
            [
                edit("fetchFromGitHub.tag", "v1.1.0"),
                edit("fetchFromGitHub.hash", NEW_SRI)
            ]
        );
        assert_eq!(
            remote.asked(),
            [HashRequest::Source(SourceTree::Tarball {
                url: "https://github.com/o/r/archive/refs/tags/v1.1.0.tar.gz".to_string(),
                root: TarballRoot::Stripped
            })]
        );
    }

    #[test]
    fn the_newest_tag_leaves_the_call_alone() {
        let remote = FixedRemote::new(refs(&[("v1.0.0", SHA), ("v1.1.0", SHA)]));
        let edits = check(
            r#"fetchgit { url = "https://e.org/r"; rev = "v1.1.0"; hash = "sha256-old"; }"#,
            "fetchgit",
            &remote,
        )
        .unwrap();
        assert_eq!(edits, []);
        assert_eq!(remote.asked(), []);
    }

    #[test]
    fn a_commit_rev_is_no_version_to_update() {
        let remote = FixedRemote::new(refs(&[("v9.0.0", SHA)]));
        let edits = check(
            &format!(
                r#"fetchgit {{ url = "https://e.org/r"; rev = "{SHA}"; hash = "sha256-old"; }}"#
            ),
            "fetchgit",
            &remote,
        )
        .unwrap();
        assert_eq!(edits, []);
    }

    #[test]
    fn follow_writes_the_branch_head_into_rev_of_builtins_fetch_git() {
        let remote = FixedRemote::new(refs(&[]));
        let edits = check(
            &format!(
                r#"builtins.fetchGit {{ # follow:branch main
                url = "https://e.org/r"; ref = "main"; rev = "{SHA}"; }}"#
            ),
            "builtins.fetchGit",
            &remote,
        )
        .unwrap();
        assert_eq!(edits, [edit("builtins.fetchGit.rev", &"a".repeat(40))]);
        assert_eq!(remote.asked(), []);
    }

    #[test]
    fn the_ref_of_builtins_fetch_git_never_moves() {
        let remote = FixedRemote::new(refs(&[("2.4", SHA), ("2.5", SHA)]));
        let edits = check(
            r#"builtins.fetchGit { url = "https://e.org/r"; ref = "2.4"; }"#,
            "builtins.fetchGit",
            &remote,
        )
        .unwrap();
        assert_eq!(edits, []);
        let result = check(
            r#"builtins.fetchGit { # follow:branch main
                url = "https://e.org/r"; ref = "main"; }"#,
            "builtins.fetchGit",
            &remote,
        );
        assert!(
            matches!(result, Err(Problem::FollowWithoutRef { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn a_nar_hash_of_builtins_fetch_git_is_a_problem_when_the_ref_moves() {
        let remote = FixedRemote::new(refs(&[]));
        let result = check(
            &format!(
                r#"builtins.fetchGit {{ # follow:branch main
                url = "https://e.org/r"; ref = "main"; rev = "{SHA}"; narHash = "sha256-old"; }}"#
            ),
            "builtins.fetchGit",
            &remote,
        );
        assert!(
            matches!(result, Err(Problem::HashNotComputed { key: "narHash", .. })),
            "{result:?}"
        );
    }

    #[test]
    fn a_tag_attribute_follows_tags_but_no_branch() {
        let call = |directive: &str| {
            check(
                &format!(
                    r#"fetchgit {{ # follow:{directive}
                url = "https://e.org/r"; tag = "v2.0.0"; }}"#
                ),
                "fetchgit",
                &FixedRemote::new(refs(&[("v1.2.0", SHA), ("v2.0.0", SHA)])),
            )
        };
        assert_eq!(call("semver ^1").unwrap(), [edit("fetchgit.tag", "v1.2.0")]);
        assert!(matches!(
            call("branch main"),
            Err(Problem::FollowBranchUnsupported { .. })
        ));
    }

    #[test]
    fn a_followed_tag_keeps_the_form_of_the_rev() {
        let remote = FixedRemote::new(refs(&[("v1.2.0", &"b".repeat(40))]));
        for (fetcher, rev, new) in [
            ("fetchgit", "v1.0.0", "v1.2.0"),
            ("fetchgit", SHA, &"b".repeat(40)),
            // Nix takes only a commit there.
            ("builtins.fetchGit", "", &"b".repeat(40)),
        ] {
            let source = format!(
                r#"{fetcher} {{ # follow:semver ^1
                url = "https://e.org/r"; rev = "{rev}"; }}"#
            );
            assert_eq!(
                check(&source, fetcher, &remote).unwrap(),
                [edit(&format!("{fetcher}.rev"), new)],
                "{source}"
            );
        }
    }

    #[test]
    fn a_pinned_call_fills_its_empty_hash_at_the_current_rev() {
        let remote = FixedRemote::new(refs(&[("v2.0.0", SHA)]));
        let edits = check(
            r#"fetchgit { # pin
                url = "https://e.org/r"; rev = "v1.0.0"; hash = ""; }"#,
            "fetchgit",
            &remote,
        )
        .unwrap();
        assert_eq!(edits, [edit("fetchgit.hash", NEW_SRI)]);
        assert!(
            matches!(&remote.asked()[..], [HashRequest::Source(SourceTree::Git(args))] if args.rev == "v1.0.0")
        );
    }

    #[test]
    fn a_pin_in_the_parentheses_around_the_argument_or_call_pins_it() {
        for source in [
            "fetchgit ( # pin\n { url = \"https://e.org/r\"; rev = \"v1.0.0\"; hash = \"\"; })",
            "{ src = ( # pin\n fetchgit { url = \"https://e.org/r\"; rev = \"v1.0.0\"; hash = \"\"; }); }",
        ] {
            let remote = FixedRemote::new(refs(&[("v2.0.0", SHA)]));
            let edits = check(source, "fetchgit", &remote).unwrap();
            assert_eq!(edits, [edit("fetchgit.hash", NEW_SRI)], "{source}");
        }
    }

    #[test]
    fn an_empty_hash_with_no_ref_is_a_problem() {
        let result = check(
            r#"fetchgit { url = "https://e.org/r"; hash = ""; }"#,
            "fetchgit",
            &FixedRemote::new(refs(&[])),
        );
        assert!(matches!(result, Err(Problem::NothingToHash { .. })));
    }

    #[test]
    fn an_inherited_hash_of_a_moving_ref_is_a_problem() {
        for hash in ["inherit hash;", "inherit (x) sha256;"] {
            let remote = FixedRemote::new(refs(&[("v1.0.0", SHA), ("v1.1.0", SHA)]));
            let result = check(
                &format!(
                    r#"fetchFromGitHub {{ owner = "o"; repo = "r"; tag = "v1.0.0"; {hash} }}"#
                ),
                "fetchFromGitHub",
                &remote,
            );
            assert!(
                matches!(result, Err(Problem::HashNotLiteral { .. })),
                "{hash}: {result:?}"
            );
            assert_eq!(remote.asked(), [], "{hash}");
        }
    }

    #[test]
    fn a_post_fetch_hook_is_a_problem_only_when_a_hash_is_needed() {
        let source = r#"fetchFromGitHub { owner = "o"; repo = "r"; tag = "v1.0.0"; hash = "sha256-old"; postFetch = "rm -r $out/docs"; }"#;
        let remote = FixedRemote::new(refs(&[("v1.0.0", SHA), ("v1.1.0", SHA)]));
        assert!(matches!(
            check(source, "fetchFromGitHub", &remote),
            Err(Problem::HashNotReproducible { .. })
        ));
        assert_eq!(remote.asked(), []);
        let at_newest = FixedRemote::new(refs(&[("v1.0.0", SHA)]));
        assert_eq!(check(source, "fetchFromGitHub", &at_newest).unwrap(), []);
    }

    #[test]
    fn an_inherited_hash_of_a_ref_that_stays_is_left_alone() {
        let remote = FixedRemote::new(refs(&[("v1.0.0", SHA)]));
        let edits = check(
            r#"fetchFromGitHub { owner = "o"; repo = "r"; tag = "v1.0.0"; inherit hash; }"#,
            "fetchFromGitHub",
            &remote,
        )
        .unwrap();
        assert_eq!(edits, []);
    }

    #[test]
    fn attributes_that_cannot_make_a_request_are_a_problem() {
        let result = check(
            r#"fetchgit { url = "https://e.org/r"; rev = "v1.0.0"; hash = ""; sparseCheckout = [ "a/${x}" ]; }"#,
            "fetchgit",
            &FixedRemote::new(refs(&[])),
        );
        assert!(matches!(
            result,
            Err(Problem::HashNotReproducible {
                reason: Unreproducible::Unreadable(AttrError::NotLiteral(key)),
                ..
            }) if key == "sparseCheckout"
        ));
    }

    #[test]
    fn a_location_that_cannot_be_read_is_a_problem() {
        let remote = FixedRemote::new(refs(&[("v1.0.0", SHA)]));
        for (source, name, reason) in [
            (
                r#"fetchFromGitHub { owner = "o"; tag = "v1.0.0"; hash = ""; }"#,
                "fetchFromGitHub",
                AttrError::Unset("repo".to_string()),
            ),
            (
                r#"fetchgit { url = 5; tag = "v1.0.0"; hash = ""; }"#,
                "fetchgit",
                AttrError::NotA {
                    key: "url".to_string(),
                    expected: "string",
                },
            ),
        ] {
            let result = check(source, name, &remote);
            assert!(
                matches!(&result, Err(Problem::SourceUnreadable { reason: r, .. }) if *r == reason),
                "{source}: {result:?}"
            );
        }
    }

    #[test]
    fn an_output_hash_moves_with_the_ref() {
        let remote = FixedRemote::new(refs(&[("v1.0.0", SHA), ("v1.1.0", SHA)]));
        let edits = check(
            r#"fetchgit { url = "https://e.org/r"; tag = "v1.0.0"; outputHash = "sha256-old"; }"#,
            "fetchgit",
            &remote,
        )
        .unwrap();
        assert_eq!(
            edits,
            [
                edit("fetchgit.tag", "v1.1.0"),
                edit("fetchgit.outputHash", NEW_SRI)
            ]
        );
    }

    #[test]
    fn a_hash_of_another_algorithm_is_a_problem_when_the_ref_moves() {
        let remote = FixedRemote::new(refs(&[("v1.0.0", SHA), ("v1.1.0", SHA)]));
        let result = check(
            r#"fetchFromGitHub { owner = "o"; repo = "r"; tag = "v1.0.0"; sha512 = "old"; }"#,
            "fetchFromGitHub",
            &remote,
        );
        assert!(
            matches!(result, Err(Problem::HashNotComputed { key: "sha512", .. })),
            "{result:?}"
        );
    }

    #[test]
    fn an_output_hash_of_another_algorithm_is_a_problem_when_the_ref_moves() {
        let remote = FixedRemote::new(refs(&[("v1.0.0", SHA), ("v1.1.0", SHA)]));
        let call = |algo: &str| {
            format!(
                r#"fetchgit {{ url = "https://e.org/r"; tag = "v1.0.0"; outputHash = "old"; outputHashAlgo = {algo}; }}"#
            )
        };
        let result = check(&call(r#""sha512""#), "fetchgit", &remote);
        assert!(
            matches!(
                result,
                Err(Problem::HashNotComputed {
                    key: "outputHashAlgo",
                    ..
                })
            ),
            "{result:?}"
        );
        let result = check(&call("algo"), "fetchgit", &remote);
        assert!(
            matches!(
                result,
                Err(Problem::HashNotLiteral {
                    key: "outputHashAlgo",
                    ..
                })
            ),
            "{result:?}"
        );
        let next_to_hash = r#"fetchgit { url = "https://e.org/r"; tag = "v1.0.0"; hash = "old"; outputHashAlgo = "sha512"; }"#;
        assert_eq!(
            check(next_to_hash, "fetchgit", &remote).unwrap(),
            [
                edit("fetchgit.tag", "v1.1.0"),
                edit("fetchgit.hash", NEW_SRI)
            ]
        );
        for algo in [r#""sha256""#, "null"] {
            let edits = check(&call(algo), "fetchgit", &remote).unwrap();
            assert_eq!(
                edits,
                [
                    edit("fetchgit.tag", "v1.1.0"),
                    edit("fetchgit.outputHash", NEW_SRI)
                ],
                "{algo}"
            );
        }
    }
}
