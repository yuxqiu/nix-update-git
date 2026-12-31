//! What the tag or branch a derivation's source moves to means for it: its new
//! `version`, the new source ref when the ref is written out, and the hash of
//! the source at the new ref.

use std::borrow::Cow;

use crate::remote::{RefTemplate, Remote, full_tag};
use crate::rules::fetcher::kind::GitFetcher;
use crate::rules::fetcher::source_tree;
use crate::rules::follow::{RefPolicy, Target, VersionPolicy};
use crate::rules::plan::{self, Plan, SourceAt};
use crate::rules::traits::{Problem, Update};
use crate::utils::VersionDetector;

use super::extract::{DerivationCall, SourceRef, WrittenKind};

pub(super) fn check(remote: &dyn Remote, call: &DerivationCall) -> Result<Vec<Update>, Problem> {
    let git_url = &call.src.source.repo.git_url;
    let compared = match &call.policy {
        RefPolicy::Version(VersionPolicy::Pinned) => None,
        RefPolicy::Version(VersionPolicy::Latest) => call.version_ref(),
        RefPolicy::Follow(_) => match call.source_ref {
            SourceRef::Fixed(_) | SourceRef::Missing => return Err(call.src.no_written_ref()),
            _ => Some(call.current_ref().unwrap_or_default()),
        },
    };
    let target = match &compared {
        Some(current) => {
            let refs = plan::refs(remote, git_url)?;
            let template = match &call.source_ref {
                SourceRef::FromVersion(template) => template.clone(),
                _ => RefTemplate::default(),
            };
            let at = match (&call.source_ref, &call.src.source.ref_attr) {
                // Beside a commit or an empty ref, the version names no branch.
                (SourceRef::Written(WrittenKind::Commit | WrittenKind::Empty, _), _) => {
                    Cow::Owned(full_tag(current))
                }
                (_, Some(ref_attr)) => ref_attr.key.full_ref(current),
                (_, None) => Cow::Borrowed(current.as_str()),
            };
            let target = call.policy.target(&at, &template, &refs, git_url)?;
            let tag = match call.source_ref {
                SourceRef::Written(WrittenKind::Name, _) => call.policy.current_tag(current, &refs),
                // Beside a commit or an empty ref, the version names no tag
                // the source is at.
                _ => None,
            };
            target.map(|target| (current, tag, target))
        }
        None => None,
    };
    let change = match target {
        Some((current, tag, target)) => call.move_to(current, tag, &target)?,
        None => call.fill_empty_ref(remote)?,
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

    /// The ref the source is at; `None` when it names none.
    fn current_ref(&self) -> Option<String> {
        self.source_ref.at(self.version_text())
    }

    /// The ref that stands for the derivation's version, which moves to a
    /// newer one: where the source is, or the version itself beside a commit
    /// or an empty ref. `None` when the source is at no version (a branch).
    fn version_ref(&self) -> Option<String> {
        match &self.source_ref {
            SourceRef::Written(WrittenKind::Commit | WrittenKind::Empty, _) => {
                Some(self.version_text().to_string())
            }
            SourceRef::Written(WrittenKind::Name, written) => {
                VersionDetector::is_version(&written.value).then(|| written.value.clone())
            }
            SourceRef::FromVersion(_) => self.current_ref(),
            SourceRef::Fixed(_) | SourceRef::Missing => None,
        }
    }

    /// The change that takes the source from the ref `current`, which is the
    /// tag `current_tag` if any, to `target`. A version that names
    /// `current_tag` moves with a tag; it stays for the head of a branch,
    /// which has none.
    fn move_to(
        &self,
        current: &str,
        current_tag: Option<&str>,
        target: &Target,
    ) -> Result<Change, Problem> {
        let (version, source_ref) = match (&self.source_ref, target) {
            (SourceRef::Fixed(_) | SourceRef::Missing, _) => return Err(self.src.no_written_ref()),
            (SourceRef::Written(_, written), _) => {
                let new_ref = self.src.new_ref(written, target)?.name().to_string();
                let version = match (&self.version, target) {
                    (Some(version), Target::Tag { name, .. }) => version
                        .at_tag(current_tag, name)
                        .map_err(|_| Problem::SrcMovesWithoutVersion {
                            from: current.to_string(),
                            to: name.clone(),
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
            (SourceRef::FromVersion(template), Target::Tag { name, .. }) => {
                // `rev = version` may hold a commit, or a full `refs/tags/<tag>`.
                let version = if *template == RefTemplate::default() {
                    target.in_place_of(current).name().to_string()
                } else {
                    template
                        .version_in(name)
                        .expect("a target is a tag the template can name")
                        .to_string()
                };
                let new_ref = template.ref_for(&version);
                ((version != self.version_text()).then_some(version), new_ref)
            }
        };
        Ok(Change::Moves {
            version,
            source_ref,
        })
    }

    /// The change that writes the version into an empty ref, when it is one:
    /// by name, or as the commit of its tag into the `rev` of
    /// `builtins.fetchGit`, which takes nothing else.
    fn fill_empty_ref(&self, remote: &dyn Remote) -> Result<Change, Problem> {
        let version = self.version_text();
        if !matches!(self.source_ref, SourceRef::Written(WrittenKind::Empty, _))
            || !VersionDetector::is_version(version)
        {
            return Ok(Change::Stays);
        }
        let source_ref = if matches!(self.src.source.fetcher, GitFetcher::BuiltinsFetchGit) {
            let refs = plan::refs(remote, &self.src.source.repo.git_url)?;
            refs.tag_sha(version).map(str::to_string)
        } else {
            Some(version.to_string())
        };
        Ok(
            source_ref.map_or(Change::Stays, |source_ref| Change::Moves {
                version: None,
                source_ref,
            }),
        )
    }
}

impl SourceRef {
    /// The ref the source is at when the derivation is at `version`; `None`
    /// when it names none.
    fn at(&self, version: &str) -> Option<String> {
        match self {
            Self::Fixed(value) => Some(value.clone()),
            Self::Written(_, written) => written.current().map(str::to_string),
            Self::FromVersion(template) => Some(template.ref_for(version)),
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
    let current = call.current_ref();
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
    use crate::remote::{GitRef, HashRequest, RefKind, Refs, SourceTree};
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
    fn an_interpolated_ref_moves_to_the_newest_tag_it_can_name() {
        let remote = FixedRemote::new(refs(&[
            ("v1.0.0-stable-linux", OLD),
            ("v1.1.0-stable-linux", NEW),
            ("v1.2.0-rc1-stable-linux", OLD),
            ("v2.0.0-stable-darwin", OLD),
            ("v3.0.0-beta-linux", OLD),
            ("v4.0.0", OLD),
        ]));
        let source = |comment: &str, os: &str| {
            format!(
                r#"stdenv.mkDerivation rec {{
  version = "1.0.0"; channel = "stable"; {os} {comment}
  src = fetchFromGitHub {{ owner = "o"; repo = "r"; rev = "v${{version}}-${{channel}}-${{os}}"; hash = "sha256-old"; }};
}}"#
            )
        };
        let linux = r#"os = "linux";"#;
        for comment in [
            "",
            "# follow:semver ^1\n",
            "# follow:regex v1\\.1.*\n",
            "# follow:regex v[14].[01].*\n",
        ] {
            assert_eq!(
                check(&source(comment, linux), &remote).unwrap(),
                [
                    edit("mkDerivation.version", "1.1.0"),
                    edit("fetchFromGitHub.hash", NEW_SRI),
                ],
                "{comment}"
            );
        }
        let problem = check(&source("# follow:semver ^2\n", linux), &remote).unwrap_err();
        assert!(
            problem
                .to_string()
                .ends_with(r#"that the ref "v${version}-stable-linux" can name"#),
            "{problem}"
        );
        // `os` is defined outside the derivation.
        let node = apply_node(&source("", ""), "stdenv.mkDerivation");
        assert!(try_extract_call(&["mkDerivation"], &node).is_none());
        let node = apply_node(&source("# follow:semver ^1\n", ""), "stdenv.mkDerivation");
        assert!(matches!(
            try_extract_call(&["mkDerivation"], &node),
            Some(Err(Problem::FollowUnsupported { .. }))
        ));
    }

    #[test]
    fn a_ref_built_from_the_version_that_looks_like_a_commit_moves_to_a_tag() {
        let version = "1".repeat(39);
        let source = format!(
            r#"stdenv.mkDerivation rec {{
  version = "{version}";
  src = fetchFromGitHub {{ # follow:regex a.*
    owner = "o"; repo = "r"; rev = "a${{version}}"; hash = "sha256-old"; }};
}}"#
        );
        let remote = FixedRemote::new(refs(&[("a1.0", NEW)]));
        assert_eq!(
            check(&source, &remote).unwrap(),
            [
                edit("mkDerivation.version", "1.0"),
                edit("fetchFromGitHub.hash", NEW_SRI),
            ]
        );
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
        let remote = FixedRemote::new(refs(&[
            ("v1.0.0", OLD),
            ("v1.2.0", NEW),
            ("v2.0.0", OLD),
            ("k8s1.29.0", OLD),
        ]));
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
            (
                "1.0.0",
                r#"rev = "refs/tags/v${version}";"#,
                vec![new_version("1.2.0")],
            ),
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
    fn a_version_moves_with_the_ref_it_names() {
        let remote = FixedRemote::new(refs(&[("v1.0", OLD), ("v1.1", NEW)]));
        for (rev, new) in [("v1.0", "v1.1"), ("refs/tags/v1.0", "refs/tags/v1.1")] {
            assert_eq!(
                check(&derivation("1.0", &format!(r#"rev = "{rev}";"#)), &remote).unwrap(),
                [
                    edit("mkDerivation.version", "1.1"),
                    edit("fetchFromGitHub.rev", new),
                    edit("fetchFromGitHub.hash", NEW_SRI),
                ]
            );
        }
    }

    #[test]
    fn a_branch_named_as_the_version_keeps_only_a_ref_that_can_name_it() {
        let branch = GitRef {
            kind: RefKind::Branch,
            name: "2.4".to_string(),
            sha: OLD.to_string(),
        };
        let tag = GitRef {
            kind: RefKind::Tag,
            name: "2.5".to_string(),
            sha: NEW.to_string(),
        };
        let remote = FixedRemote::new(Refs::new(vec![branch, tag]));
        for (src, moves) in [
            (r#"rev = "2.4";"#, false),
            ("rev = version;", false),
            (r#"rev = "${version}";"#, false),
            (r#"rev = "1111111111111111111111111111111111111111";"#, true),
            (r#"rev = "";"#, true),
            (r#"tag = "2.4";"#, true),
            ("tag = version;", true),
            (r#"rev = "refs/tags/2.4";"#, true),
            (r#"rev = "refs/tags/${version}";"#, true),
        ] {
            let edits = check(&derivation("2.4", src), &remote).unwrap();
            assert_eq!(
                edits.contains(&edit("mkDerivation.version", "2.5")),
                moves,
                "{src}: {edits:?}"
            );
        }
    }

    #[test]
    fn a_ref_the_version_does_not_name_moves_without_it() {
        // Whether or not the repository has the tag the source is at.
        for tags in [&[("v1.0", OLD), ("v1.1", NEW)][..], &[("v1.1", NEW)]] {
            let remote = FixedRemote::new(refs(tags));
            for version in ["9.0", "1", "0.9"] {
                assert_eq!(
                    check(&derivation(version, r#"rev = "v1.0";"#), &remote).unwrap(),
                    [
                        edit("fetchFromGitHub.rev", "v1.1"),
                        edit("fetchFromGitHub.hash", NEW_SRI),
                    ],
                    "{version}"
                );
            }
        }
        assert_eq!(
            follow("semver ^1", r#"version = "9.0.0";"#, r#"rev = "v1.0.0";"#).unwrap(),
            [edit("fetchFromGitHub.rev", "v1.2.0")]
        );
    }

    #[test]
    fn the_rev_of_builtins_fetch_git_is_always_a_commit() {
        let remote = FixedRemote::new(refs(&[("1.0", OLD), ("1.1", NEW)]));
        for (comment, rev, new) in [("", "1.0", NEW), ("", "", NEW), ("# pin", "", OLD)] {
            let source = format!(
                r#"stdenv.mkDerivation rec {{ {comment}
  version = "1.0";
  src = builtins.fetchGit {{ url = "https://e.org/r"; rev = "{rev}"; }};
}}"#
            );
            assert_eq!(
                check(&source, &remote).unwrap().last(),
                Some(&edit("builtins.fetchGit.rev", new)),
                "{source}"
            );
        }
    }

    #[test]
    fn a_source_at_a_branch_named_like_a_version_follows_tags() {
        assert_eq!(
            follow("semver ^1", r#"version = "1.0.0";"#, r#"rev = "1.x";"#).unwrap(),
            [
                edit("mkDerivation.version", "1.2.0"),
                edit("fetchFromGitHub.rev", "v1.2.0"),
            ]
        );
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
        let cases: [(&str, &str, IsExpected); 6] = [
            ("branch main", r#"rev = "v${version}";"#, |problem| {
                matches!(problem, Problem::FollowBranchUnsupported { .. })
            }),
            ("branch main", r#"tag = "v1.0.0";"#, |problem| {
                matches!(problem, Problem::FollowBranchUnsupported { .. })
            }),
            ("semver ^1", r#"rev = "r-${version}";"#, |problem| {
                matches!(problem, Problem::FollowNoMatch { .. })
            }),
            ("semver ^9", r#"rev = "v1.0.0-${pname}";"#, |problem| {
                matches!(problem, Problem::FollowWithoutRef { .. })
            }),
            ("semver ^1", "", |problem| {
                matches!(problem, Problem::FollowWithoutRef { .. })
            }),
            ("regex k8s.*", r#"rev = "v1.0.0";"#, |problem| {
                matches!(problem, Problem::SrcMovesWithoutVersion { .. })
            }),
        ];
        for (directive, src, is_expected) in cases {
            let problem = follow(directive, r#"pname = "p"; version = "1.0.0";"#, src).unwrap_err();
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
