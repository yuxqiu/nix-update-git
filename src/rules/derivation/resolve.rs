//! What a newer tag means for a derivation: its new `version`, the new
//! source ref when the ref is written out, and the hash of the source at
//! the new ref.

use std::cmp::Ordering;

use crate::remote::{Refs, Remote};
use crate::rules::fetcher::source_tree;
use crate::rules::follow::{RefPolicy, Target, VersionPolicy};
use crate::rules::plan::{self, Plan, SourceAt};
use crate::rules::traits::{Problem, Update};
use crate::utils::VersionDetector;

use super::extract::{DerivationCall, SourceRef, VersionRef, WrittenKind};

pub(super) fn check(remote: &dyn Remote, call: &DerivationCall) -> Result<Vec<Update>, Problem> {
    let git_url = &call.src.source.repo.git_url;
    let version = call.version_text();
    let change = match &call.policy {
        RefPolicy::Version(VersionPolicy::Pinned) => call.source_ref.at_current(version),
        RefPolicy::Version(VersionPolicy::Latest) => match call.source_ref.version_query(version) {
            Some(current) => {
                let refs = plan::refs(remote, git_url)?;
                call.source_ref.decide(version, &current, &refs)
            }
            None => call.source_ref.at_current(version),
        },
        RefPolicy::Follow(_) => {
            let refs = plan::refs(remote, git_url)?;
            let current = call.source_ref.at(version).unwrap_or_default();
            match call.policy.target(&current, &refs, git_url)? {
                Some(target) => call.follow(&current, &target)?,
                None => Change::Stays,
            }
        }
    };
    plan_edits(call, &change)?.finish(remote)
}

/// What happens to the source.
enum Change {
    /// Version and ref stay.
    Stays,
    /// The source is then at `source_ref`, and the version moves to
    /// `version`, if any.
    Moves {
        version: Option<String>,
        source_ref: String,
    },
}

impl DerivationCall {
    /// The text of the `version`; `""` without one, which no ref is built
    /// from then.
    fn version_text(&self) -> &str {
        self.version
            .as_ref()
            .map_or("", |version| version.value.as_str())
    }

    /// The change when a `# follow:` picks `target` for the source, now at
    /// `current`. The version moves with a tag, and stays for the head of a
    /// branch, which has none.
    fn follow(&self, current: &str, target: &Target) -> Result<Change, Problem> {
        let git_url = || self.src.source.repo.git_url.clone();
        let (version, source_ref) = match (&self.source_ref, target) {
            (SourceRef::Fixed(_) | SourceRef::Missing, _) => return Err(self.src.no_written_ref()),
            (SourceRef::Written(_, written), _) => {
                let new_ref = self.src.new_ref(written, target)?.name().to_string();
                let version = match (&self.version, target) {
                    (Some(version), Target::Tag { name, .. }) => version
                        .at_tag(current, name)
                        .map_err(|_| Problem::SrcMovesWithoutVersion {
                            url: format!("{} at {current}", git_url()),
                            new_url: name.clone(),
                            function: self.function.to_string(),
                        })?,
                    _ => None,
                };
                (version, new_ref)
            }
            (SourceRef::FromVersion(_), Target::Branch { .. }) => {
                return Err(Problem::FollowBranchUnsupported {
                    on: format!(
                        "the src of a {} call that builds its ref from `version`",
                        self.function
                    ),
                });
            }
            (SourceRef::FromVersion(version_ref), Target::Tag { name, .. }) => {
                let version = match version_ref {
                    VersionRef::Ident => Some(name.clone()),
                    VersionRef::Template(template) => template.version_in(name),
                }
                .ok_or_else(|| Problem::FollowedTagUnwritable {
                    git_url: git_url(),
                    tag: name.clone(),
                })?;
                let moved = (version != self.version_text()).then_some(version);
                (moved, name.clone())
            }
        };
        Ok(Change::Moves {
            version,
            source_ref,
        })
    }
}

impl SourceRef {
    /// The ref compared with the repository's tags when the derivation is
    /// at `version`, or `None` when the ref does not follow the version.
    /// That is where the source is, except that a commit or an empty ref
    /// is compared as the version it stands for, and a ref that names
    /// neither is not compared at all.
    fn version_query(&self, version: &str) -> Option<String> {
        match self {
            Self::Written(WrittenKind::Commit | WrittenKind::Empty, _) => Some(version.to_string()),
            Self::Written(WrittenKind::Other, _) | Self::Fixed(_) => None,
            Self::Written(WrittenKind::Version, _) | Self::FromVersion(_) | Self::Missing => {
                self.at(version)
            }
        }
    }

    /// The change when the version stays at `version`: an empty ref is
    /// filled with it, unless it is no version.
    fn at_current(&self, version: &str) -> Change {
        match self {
            Self::Written(WrittenKind::Empty, _) if VersionDetector::is_version(version) => {
                Change::Moves {
                    version: None,
                    source_ref: version.to_string(),
                }
            }
            _ => Change::Stays,
        }
    }

    /// What the newest tag newer than `current` (from
    /// [`Self::version_query`]) means for a derivation at `version`.
    fn decide(&self, version: &str, current: &str, refs: &Refs) -> Change {
        let Some(newer) = refs.newer_tag(current) else {
            return self.at_current(version);
        };
        match self {
            Self::Written(WrittenKind::Version | WrittenKind::Empty, _)
            | Self::FromVersion(VersionRef::Ident) => Change::Moves {
                source_ref: newer.clone(),
                version: Some(newer),
            },
            Self::Written(WrittenKind::Commit, _) => {
                refs.tag_sha(&newer)
                    .map_or(Change::Stays, |sha| Change::Moves {
                        source_ref: sha.to_string(),
                        version: Some(newer),
                    })
            }
            Self::FromVersion(VersionRef::Template(template)) => template
                .version_in(&newer)
                .filter(|candidate| {
                    VersionDetector::is_version(candidate)
                        && VersionDetector::compare(version, candidate) == Ordering::Less
                })
                .map_or(Change::Stays, |new_version| Change::Moves {
                    version: Some(new_version),
                    source_ref: newer,
                }),
            Self::Written(WrittenKind::Other, _) | Self::Fixed(_) | Self::Missing => Change::Stays,
        }
    }

    /// The ref the source is at when the derivation is at `version`; `None`
    /// when it names none.
    fn at(&self, version: &str) -> Option<String> {
        match self {
            Self::Fixed(value) => Some(value.clone()),
            Self::Written(_, written) => written.current().map(str::to_string),
            Self::FromVersion(VersionRef::Template(template)) => template.ref_for(version),
            Self::FromVersion(VersionRef::Ident) => Some(version.to_string()),
            Self::Missing => None,
        }
    }
}

/// The edits for `change`: the version, a ref written out, and the hash when
/// the source moved or the hash is empty; the same for the hash of its
/// dependencies.
fn plan_edits(call: &DerivationCall, change: &Change) -> Result<Plan, Problem> {
    let (new_version, new_ref) = match change {
        Change::Stays => (None, None),
        Change::Moves {
            version,
            source_ref,
        } => (version.as_deref(), Some(source_ref.as_str())),
    };
    let current = call.source_ref.at(call.version_text());
    let moved_to = new_ref.filter(|&new_ref| current.as_deref() != Some(new_ref));
    let mut edits = Vec::new();
    if let (Some(version), Some(new_version)) = (&call.version, new_version) {
        edits.push(version.edit(call.function, new_version));
    }
    if let (SourceRef::Written(_, written), Some(new_ref)) = (&call.source_ref, moved_to) {
        edits.push(call.src.ref_edit(written, new_ref));
    }
    let at = moved_to.map_or(SourceAt::Current(current.as_deref()), SourceAt::Moved);
    let plan = call.src.plan(edits, at)?;
    match &call.dependencies {
        Some(dependencies) => {
            dependencies.plan(plan, &call.src.source.repo.git_url, at, |source_ref| {
                source_tree(&call.src, source_ref)
            })
        }
        None => Ok(plan),
    }
}

#[cfg(test)]
mod tests {
    use crate::remote::{HashRequest, SourceTree};
    use crate::rules::derivation::extract::try_extract_call;
    use crate::rules::plan::test_support::{FixedRemote, NEW_SRI, apply_node, edit, labels, refs};
    use crate::rules::traits::Problem;
    use crate::utils::TarballRoot;

    /// The edits `check` makes to the `mkDerivation` in `source` when its
    /// repository has `remote`'s refs.
    fn check(source: &str, remote: &FixedRemote) -> Result<Vec<(String, String)>, Problem> {
        let node = apply_node(source, "stdenv.mkDerivation");
        let call = try_extract_call(&["mkDerivation"], &node).unwrap()?;
        super::check(remote, &call).map(|edits| labels(&edits))
    }

    fn derivation(version: &str, src: &str) -> String {
        format!(
            r#"stdenv.mkDerivation rec {{
  pname = "r";
  version = "{version}";
  src = fetchFromGitHub {{ owner = "o"; repo = "r"; {src} hash = "sha256-old"; }};
}}"#
        )
    }

    const OLD: &str = "1111111111111111111111111111111111111111";
    const NEW: &str = "2222222222222222222222222222222222222222";

    fn archive(rev: &str) -> HashRequest {
        HashRequest::Source(SourceTree::Tarball {
            url: format!("https://github.com/o/r/archive/{rev}.tar.gz"),
            root: TarballRoot::Stripped,
        })
    }

    #[test]
    fn a_ref_written_as_the_version_moves_with_it() {
        let remote = FixedRemote::new(refs(&[("v1.0", OLD), ("v1.1", NEW)]));
        let edits = check(&derivation("v1.0", r#"rev = "v1.0";"#), &remote).unwrap();
        assert_eq!(
            edits,
            [
                edit("mkDerivation.version", "v1.1"),
                edit("fetchFromGitHub.rev", "v1.1"),
                edit("fetchFromGitHub.hash", NEW_SRI),
            ]
        );
        assert_eq!(remote.asked(), [archive("v1.1")]);
    }

    #[test]
    fn a_commit_ref_moves_to_the_commit_of_the_newer_tag() {
        let remote = FixedRemote::new(refs(&[("1.0", OLD), ("1.1", NEW)]));
        let edits = check(&derivation("1.0", &format!(r#"rev = "{OLD}";"#)), &remote).unwrap();
        assert_eq!(
            edits,
            [
                edit("mkDerivation.version", "1.1"),
                edit("fetchFromGitHub.rev", NEW),
                edit("fetchFromGitHub.hash", NEW_SRI),
            ]
        );
        assert_eq!(remote.asked(), [archive(NEW)]);
    }

    #[test]
    fn an_interpolated_ref_moves_through_the_version_alone() {
        let remote = FixedRemote::new(refs(&[("v1.0", OLD), ("v1.2", NEW)]));
        let edits = check(&derivation("1.0", r#"rev = "v${version}";"#), &remote).unwrap();
        assert_eq!(
            edits,
            [
                edit("mkDerivation.version", "1.2"),
                edit("fetchFromGitHub.hash", NEW_SRI)
            ]
        );
        assert_eq!(remote.asked(), [archive("v1.2")]);
    }

    #[test]
    fn an_interpolated_ref_without_the_version_does_not_follow_it() {
        let remote = FixedRemote::new(refs(&[("r-stable", OLD), ("1.1", NEW)]));
        let edits = check(&derivation("1.0", r#"rev = "${pname}-stable";"#), &remote).unwrap();
        assert_eq!(edits, []);
        assert_eq!(remote.asked(), []);
    }

    #[test]
    fn an_empty_ref_is_filled_with_the_current_version() {
        let remote = FixedRemote::new(refs(&[("1.0", OLD)]));
        let edits = check(&derivation("1.0", r#"rev = "";"#), &remote).unwrap();
        assert_eq!(
            edits,
            [
                edit("fetchFromGitHub.rev", "1.0"),
                edit("fetchFromGitHub.hash", NEW_SRI)
            ]
        );
        assert_eq!(remote.asked(), [archive("1.0")]);
    }

    #[test]
    fn a_branch_ref_is_left_alone() {
        let remote = FixedRemote::new(refs(&[("1.1", NEW)]));
        let edits = check(&derivation("1.0", r#"rev = "main";"#), &remote).unwrap();
        assert_eq!(edits, []);
    }

    #[test]
    fn a_pinned_derivation_keeps_its_version_and_fills_an_empty_hash() {
        let remote = FixedRemote::new(refs(&[("v1.0", OLD), ("v1.1", NEW)]));
        let source = r#"stdenv.mkDerivation rec { # pin
  version = "v1.0";
  src = fetchFromGitHub { owner = "o"; repo = "r"; rev = "v1.0"; hash = ""; };
}"#;
        let edits = check(source, &remote).unwrap();
        assert_eq!(edits, [edit("fetchFromGitHub.hash", NEW_SRI)]);
        assert_eq!(remote.asked(), [archive("v1.0")]);
    }

    /// The edits a `# follow:` makes to a derivation at `version` whose source
    /// is at `src`, by label and value, without the hash.
    fn follow(directive: &str, version: &str, src: &str) -> Result<Vec<(String, String)>, Problem> {
        let source = format!(
            r#"stdenv.mkDerivation rec {{
  {version}
  src = fetchFromGitHub {{ # follow:{directive}
    owner = "o"; repo = "r"; {src} hash = "sha256-old"; }};
}}"#
        );
        let remote = FixedRemote::new(refs(&[("v1.0.0", OLD), ("v1.2.0", NEW), ("v2.0.0", OLD)]));
        let mut edits = check(&source, &remote)?;
        if !edits.is_empty() {
            assert_eq!(edits.pop(), Some(edit("fetchFromGitHub.hash", NEW_SRI)));
        }
        Ok(edits)
    }

    #[test]
    fn a_followed_tag_moves_the_version_however_the_ref_is_written() {
        let new_version = |new| edit("mkDerivation.version", new);
        let rev = |new| edit("fetchFromGitHub.rev", new);
        let commit = format!(r#"rev = "{OLD}";"#);
        for (written, src, edits) in [
            (
                "1.0.0",
                r#"rev = "v${version}";"#,
                vec![new_version("1.2.0")],
            ),
            // The directive says where the source is, so it can move back.
            (
                "2.0.0",
                r#"rev = "v${version}";"#,
                vec![new_version("1.2.0")],
            ),
            ("1.2.0", r#"rev = "v${version}";"#, vec![]),
            ("v1.0.0", "rev = version;", vec![new_version("v1.2.0")]),
            (
                "1.0.0",
                r#"rev = "v1.0.0";"#,
                vec![new_version("1.2.0"), rev("v1.2.0")],
            ),
            ("1.0.0", &commit, vec![new_version("1.2.0"), rev(NEW)]),
            (
                "1.0.0",
                r#"tag = "v1.0.0";"#,
                vec![new_version("1.2.0"), edit("fetchFromGitHub.tag", "v1.2.0")],
            ),
        ] {
            let attr = format!(r#"version = "{written}";"#);
            for directive in ["semver ^1", r"regex v1\..*"] {
                assert_eq!(
                    follow(directive, &attr, src).unwrap(),
                    edits,
                    "{written} {src} {directive}"
                );
            }
        }
    }

    #[test]
    fn a_followed_branch_moves_the_rev_and_leaves_the_version() {
        let head = "a".repeat(40);
        for version in [
            r#"version = "1.0.0";"#,
            r#"version = "0-unstable-2025-01-31";"#,
            r#"version = "unstable";"#,
            r#"name = "r";"#,
        ] {
            for rev in [OLD, "v1.0.0", "main", ""] {
                assert_eq!(
                    follow("branch main", version, &format!(r#"rev = "{rev}";"#)).unwrap(),
                    [edit("fetchFromGitHub.rev", &head)],
                    "{version} {rev}"
                );
            }
        }
    }

    #[test]
    fn a_follow_the_ref_cannot_carry_out_is_a_problem() {
        type IsExpected = fn(&Problem) -> bool;
        let cases: [(&str, &str, IsExpected); 5] = [
            ("branch main", r#"rev = "v${version}";"#, |problem| {
                matches!(problem, Problem::FollowBranchUnsupported { .. })
            }),
            ("branch main", r#"tag = "v1.0.0";"#, |problem| {
                matches!(problem, Problem::FollowBranchUnsupported { .. })
            }),
            ("semver ^1", r#"rev = "r-${version}";"#, |problem| {
                matches!(problem, Problem::FollowedTagUnwritable { .. })
            }),
            ("semver ^1", "", |problem| {
                matches!(problem, Problem::FollowWithoutRef { .. })
            }),
            ("semver ^1", r#"rev = "v2.0.0";"#, |problem| {
                matches!(problem, Problem::SrcMovesWithoutVersion { .. })
            }),
        ];
        for (directive, src, is_expected) in cases {
            let problem = follow(directive, r#"version = "1.0.0";"#, src).unwrap_err();
            assert!(is_expected(&problem), "{directive} {src}: {problem}");
        }
    }

    #[test]
    fn a_derivation_without_a_version_stays_and_fills_its_empty_hash() {
        let remote = FixedRemote::new(refs(&[("v1.1", NEW)]));
        for version in [r#"name = "r";"#, r#"version = "unstable";"#] {
            let source = format!(
                r#"stdenv.mkDerivation {{
  {version}
  src = fetchFromGitHub {{ owner = "o"; repo = "r"; rev = "v1.0"; hash = ""; }};
}}"#
            );
            let edits = check(&source, &remote).unwrap();
            assert_eq!(edits, [edit("fetchFromGitHub.hash", NEW_SRI)], "{version}");
        }
    }

    #[test]
    fn a_pinned_derivation_fills_an_empty_ref_and_hash_at_its_version() {
        let remote = FixedRemote::new(refs(&[("1.0", OLD), ("1.1", NEW)]));
        let source = r#"stdenv.mkDerivation rec { # pin
  version = "1.0";
  src = fetchFromGitHub { owner = "o"; repo = "r"; rev = ""; hash = ""; };
}"#;
        let edits = check(source, &remote).unwrap();
        assert_eq!(
            edits,
            [
                edit("fetchFromGitHub.rev", "1.0"),
                edit("fetchFromGitHub.hash", NEW_SRI)
            ]
        );
        assert_eq!(remote.asked(), [archive("1.0")]);
    }

    #[test]
    fn a_hash_that_is_no_string_literal_is_a_problem_when_the_version_moves() {
        for hash in ["hash = srcHash;", "inherit hash;", "inherit (x) sha256;"] {
            let remote = FixedRemote::new(refs(&[("v1.0", OLD), ("v1.1", NEW)]));
            let source = format!(
                r#"stdenv.mkDerivation rec {{
  version = "v1.0";
  srcHash = "sha256-old";
  src = fetchFromGitHub {{ owner = "o"; repo = "r"; rev = "v1.0"; {hash} }};
}}"#
            );
            let result = check(&source, &remote);
            assert!(
                matches!(result, Err(Problem::HashNotLiteral { .. })),
                "{hash}: {result:?}"
            );
            assert_eq!(remote.asked(), [], "{hash}");
        }
    }

    #[test]
    fn a_hash_that_is_no_string_literal_is_left_alone_at_the_newest_version() {
        let remote = FixedRemote::new(refs(&[("v1.0", OLD)]));
        let source = r#"stdenv.mkDerivation rec {
  version = "v1.0";
  srcHash = "sha256-old";
  src = fetchFromGitHub { owner = "o"; repo = "r"; rev = "v1.0"; hash = srcHash; };
}"#;
        assert_eq!(check(source, &remote).unwrap(), []);
    }

    #[test]
    fn an_empty_hash_with_no_ref_is_a_problem() {
        let source = r#"stdenv.mkDerivation rec {
  version = "1.0";
  src = fetchgit { url = "https://e.org/r"; hash = ""; };
}"#;
        assert!(matches!(
            check(source, &FixedRemote::new(refs(&[]))),
            Err(Problem::NothingToHash { .. })
        ));
    }

    #[test]
    fn the_ref_of_builtins_fetch_git_does_not_move_the_version() {
        let remote = FixedRemote::new(refs(&[("1.0", OLD), ("1.1", NEW)]));
        for src in [
            r"ref = version;",
            r#"ref = "1.0";"#,
            r#"ref = "v${version}";"#,
        ] {
            let source = format!(
                r#"stdenv.mkDerivation rec {{
  version = "1.0";
  src = builtins.fetchGit {{ url = "https://e.org/r"; {src} }};
}}"#
            );
            assert_eq!(check(&source, &remote).unwrap(), [], "{src}");
        }
    }
}
