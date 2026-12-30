//! What the comments on a source allow its ref to do (`# pin`, `# follow:`),
//! and where a ref moves under that policy.

use crate::parser::NixNode;
use crate::remote::{NewRef, Refs};
use crate::rules::traits::Problem;
use crate::utils::VersionDetector;

/// What the comments on a source allow its ref to do. `# pin` wins over
/// `# follow:`.
pub enum RefPolicy {
    /// No `# follow:`: the ref stays (`# pin`) or moves to the newest tag.
    Version(VersionPolicy),
    /// `# follow:`: the ref moves to what the directive picks.
    Follow(FollowSpec),
}

impl RefPolicy {
    /// The policy the comments on `nodes` give. A `# follow:` that is not
    /// one of `branch NAME`, `regex PATTERN` or `semver REQUIREMENT` is a
    /// problem.
    pub fn read(nodes: &[&NixNode]) -> Result<Self, Problem> {
        if nodes.iter().any(|node| node.has_pin_comment()) {
            return Ok(Self::Version(VersionPolicy::Pinned));
        }
        nodes
            .iter()
            .find_map(|node| node.follow_comment())
            .map_or(Ok(Self::Version(VersionPolicy::Latest)), |directive| {
                FollowSpec::parse(&directive).map(Self::Follow)
            })
    }

    /// The policy the comments on `nodes` give a source whose ref follows
    /// nothing. A `# follow:` there, valid or not, is
    /// `Problem::FollowUnsupported` naming the source as `on`.
    pub fn read_without_follow(nodes: &[&NixNode], on: &str) -> Result<VersionPolicy, Problem> {
        match Self::read(nodes) {
            Ok(Self::Version(policy)) => Ok(policy),
            Ok(Self::Follow(_)) | Err(_) => Err(Problem::FollowUnsupported { on: on.to_string() }),
        }
    }

    /// This policy for a source whose ref can only be the name of a tag. A
    /// `# follow:branch` picks a commit and names no tag, so it is
    /// `Problem::FollowBranchUnsupported` naming the source as `on`.
    pub fn for_tags(&self, on: &str) -> Result<TagPolicy, Problem> {
        match self {
            Self::Version(policy) => Ok(TagPolicy::Version(*policy)),
            Self::Follow(FollowSpec::Tag(spec)) => Ok(TagPolicy::Follow(spec.clone())),
            Self::Follow(FollowSpec::Branch(_)) => {
                Err(Problem::FollowBranchUnsupported { on: on.to_string() })
            }
        }
    }

    /// The ref a source at `current` moves to, from the refs of its
    /// repository at `git_url`; `None` when it stays. A newer version is a
    /// tag; a `# follow:` picks a commit.
    pub fn next_ref(
        &self,
        current: &str,
        refs: &Refs,
        git_url: &str,
    ) -> Result<Option<NewRef>, Problem> {
        match self {
            Self::Version(policy) => Ok(policy.next_tag(current, refs).map(NewRef::Tag)),
            Self::Follow(spec) => spec
                .commit(refs, git_url)
                .map(|sha| (sha != current).then(|| NewRef::Commit(sha.to_string()))),
        }
    }
}

/// What the comments on a source allow its ref to do when the ref can only be
/// the name of a tag: a flake input, whose commit is in `flake.lock`, or the
/// URL of a release asset, which is served under its tag.
pub enum TagPolicy {
    Version(VersionPolicy),
    /// `# follow:regex` or `# follow:semver`: the ref moves to the tag the
    /// directive picks.
    Follow(TagSpec),
}

impl TagPolicy {
    /// The tag a source at `current` moves to, from the refs of its
    /// repository at `git_url`; `None` when it stays. A `# follow:semver`
    /// keeps the prefix of a `current` that is a version tag: `lib-v1.0.0`
    /// moves to no `cli-v1.1.0`, and `v1.0.0` to no `1.1.0`.
    pub fn next_tag(
        &self,
        current: &str,
        refs: &Refs,
        git_url: &str,
    ) -> Result<Option<String>, Problem> {
        match self {
            Self::Version(policy) => Ok(policy.next_tag(current, refs)),
            Self::Follow(spec) => {
                let kept_prefix = (matches!(spec.pattern, TagPattern::Semver(_))
                    && VersionDetector::is_version(current)
                    && refs.tag_sha(current).is_some())
                .then(|| VersionDetector::split_prefix(current).0);
                let tags = refs.tags().filter(|(name, _)| {
                    kept_prefix.is_none_or(|prefix| VersionDetector::split_prefix(name).0 == prefix)
                });
                let (tag, _) = spec.newest(tags, git_url)?;
                Ok((tag != current).then(|| tag.to_string()))
            }
        }
    }
}

/// What the comments on a source allow its version to do when no
/// `# follow:` picks its ref.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionPolicy {
    /// `# pin`: the version stays; an empty hash is still filled.
    Pinned,
    /// No directive: the version moves to the newest tag shaped like it.
    Latest,
}

impl VersionPolicy {
    /// The newest tag a source at `current` moves to, or `None` when it
    /// stays.
    fn next_tag(self, current: &str, refs: &Refs) -> Option<String> {
        match self {
            Self::Pinned => None,
            Self::Latest => refs.newer_tag(current),
        }
    }
}

/// A `# follow:` directive.
pub enum FollowSpec {
    /// `branch NAME`: the head of the branch.
    Branch(String),
    /// `regex PATTERN` or `semver REQUIREMENT`: the newest tag it matches.
    Tag(TagSpec),
}

/// A `# follow:` directive that picks a tag: its text after `follow:`, and
/// the tags it matches.
#[derive(Clone)]
pub struct TagSpec {
    written: String,
    pattern: TagPattern,
}

#[derive(Clone)]
enum TagPattern {
    /// Matches the whole tag name.
    Regex(regex::Regex),
    Semver(semver::VersionReq),
}

impl FollowSpec {
    /// Parses the text after `# follow:`.
    fn parse(directive: &str) -> Result<Self, Problem> {
        let invalid = |source| Problem::InvalidFollowDirective {
            directive: directive.to_string(),
            source,
        };
        let (kind, rest) = directive.split_once(' ').unwrap_or((directive, ""));
        let value = match rest.trim() {
            "" if matches!(kind, "branch" | "regex" | "semver") => {
                return Err(invalid(anyhow::anyhow!("'{kind}' needs a value")));
            }
            value => value,
        };
        let pattern = match kind {
            "branch" => return Ok(Self::Branch(value.to_string())),
            "regex" => regex::Regex::new(&format!("^(?:{value})$"))
                .map(TagPattern::Regex)
                .map_err(|e| anyhow::anyhow!("invalid regex '{value}': {e:#}")),
            "semver" => semver::VersionReq::parse(value)
                .map(TagPattern::Semver)
                .map_err(|e| anyhow::anyhow!("invalid semver requirement '{value}': {e:#}")),
            other => Err(anyhow::anyhow!(
                "expected branch, regex or semver, found '{other}'"
            )),
        }
        .map_err(invalid)?;
        Ok(Self::Tag(TagSpec {
            written: directive.to_string(),
            pattern,
        }))
    }

    /// The commit this directive picks from a repository's refs.
    fn commit<'a>(&self, refs: &'a Refs, git_url: &str) -> Result<&'a str, Problem> {
        match self {
            Self::Branch(branch) => refs
                .branch_sha(branch)
                .ok_or_else(|| Problem::FollowNoMatch {
                    git_url: git_url.to_string(),
                    directive: format!("branch {branch}"),
                }),
            Self::Tag(spec) => spec.newest(refs.tags(), git_url).map(|(_, sha)| sha),
        }
    }
}

impl TagSpec {
    /// The newest of `tags`, each its name and commit, that this directive
    /// matches. None is a problem naming the repository `git_url`.
    fn newest<'a>(
        &self,
        tags: impl Iterator<Item = (&'a str, &'a str)>,
        git_url: &str,
    ) -> Result<(&'a str, &'a str), Problem> {
        match &self.pattern {
            TagPattern::Regex(regex) => tags
                .filter(|(name, _)| regex.is_match(name))
                .max_by(|(a, _), (b, _)| VersionDetector::compare(a, b)),
            TagPattern::Semver(requirement) => tags
                .filter_map(|tag| Some((tag_semver(tag.0)?, tag)))
                .filter(|(version, _)| requirement.matches(version))
                .max_by(|(a, _), (b, _)| a.cmp(b))
                .map(|(_, tag)| tag),
        }
        .ok_or_else(|| Problem::FollowNoMatch {
            git_url: git_url.to_string(),
            directive: self.written.clone(),
        })
    }
}

/// The semantic version a tag names, after its prefix (such as `v`).
fn tag_semver(tag: &str) -> Option<semver::Version> {
    semver::Version::parse(VersionDetector::split_prefix(tag).1).ok()
}

#[cfg(test)]
mod tests {
    use super::{FollowSpec, RefPolicy, TagPolicy, VersionPolicy};
    use crate::remote::{GitRef, NewRef, RefKind, Refs};
    use crate::rules::traits::Problem;

    fn git_ref(kind: RefKind, name: &str, sha: &str) -> GitRef {
        GitRef {
            kind,
            name: name.to_string(),
            sha: sha.to_string(),
        }
    }

    fn refs() -> Refs {
        Refs::new(vec![
            git_ref(RefKind::Branch, "main", "aaaa"),
            git_ref(RefKind::Tag, "v1.0.0", "1111"),
            git_ref(RefKind::Tag, "v1.2.0", "1222"),
            git_ref(RefKind::Tag, "0.1.5", "0015"),
            git_ref(RefKind::Tag, "v2.0.0", "2000"),
        ])
    }

    fn follow(directive: &str) -> RefPolicy {
        RefPolicy::Follow(FollowSpec::parse(directive).unwrap())
    }

    /// The commit `directive` moves a source at `current` to.
    fn next(directive: &str, current: &str) -> Result<Option<String>, Problem> {
        follow(directive)
            .next_ref(current, &refs(), "url")
            .map(|new_ref| {
                new_ref.map(|new_ref| match new_ref {
                    NewRef::Commit(sha) => sha,
                    NewRef::Tag(tag) => panic!("follow picked the tag {tag}, not a commit"),
                })
            })
    }

    #[test]
    fn follow_branch_moves_to_its_head() {
        assert_eq!(
            next("branch main", "0000").unwrap().as_deref(),
            Some("aaaa")
        );
    }

    #[test]
    fn follow_at_the_picked_commit_does_not_move() {
        assert_eq!(next("branch main", "aaaa").unwrap(), None);
    }

    #[test]
    fn follow_regex_matches_the_whole_tag() {
        assert_eq!(next("regex v1\\..*", "").unwrap().as_deref(), Some("1222"));
        assert!(matches!(
            next("regex v[0-9]+\\.[0-9]+", ""),
            Err(Problem::FollowNoMatch { .. })
        ));
    }

    #[test]
    fn follow_semver_picks_the_newest_matching_tag() {
        for (directive, picked) in [
            ("semver ^1", "1222"),
            ("semver 0.1", "0015"),
            ("semver >1.0.0", "2000"),
        ] {
            assert_eq!(
                next(directive, "").unwrap().as_deref(),
                Some(picked),
                "{directive}"
            );
        }
    }

    /// The tag `directive` moves a source at `current` to, among `tags`.
    fn next_tag(directive: &str, current: &str, tags: &[&str]) -> Result<Option<String>, Problem> {
        let refs = Refs::new(
            tags.iter()
                .map(|tag| git_ref(RefKind::Tag, tag, "1111"))
                .collect(),
        );
        follow(directive)
            .for_tags("the source")?
            .next_tag(current, &refs, "url")
    }

    #[test]
    fn a_ref_that_names_a_tag_moves_to_the_tag_a_follow_picks() {
        let tags = [
            "v1.0.0",
            "v1.2.0",
            "v2.0.0",
            "1.9.0",
            "lib-v1.0.0",
            "lib-v1.8.0",
        ];
        for (directive, current, picked) in [
            ("semver ^1.0", "v1.0.0", Some("v1.2.0")),
            ("semver ^1.0", "v1.2.0", None),
            // The directive says where the ref is, so it can move back.
            ("semver ^1.0", "v2.0.0", Some("v1.2.0")),
            ("semver ^1.0", "lib-v1.0.0", Some("lib-v1.8.0")),
            ("semver ^1.0", "main", Some("1.9.0")),
            // A branch, for all that it looks like a version.
            ("semver ^1.0", "release-1.x", Some("1.9.0")),
            ("regex v1\\..*", "v1.0.0", Some("v1.2.0")),
            // A pattern matches the whole tag, so it can change the prefix.
            ("regex lib-v.*", "v1.0.0", Some("lib-v1.8.0")),
        ] {
            assert_eq!(
                next_tag(directive, current, &tags).unwrap().as_deref(),
                picked,
                "{directive} at {current}"
            );
        }
        assert!(matches!(
            next_tag("semver ^3", "v1.0.0", &tags),
            Err(Problem::FollowNoMatch { .. })
        ));
    }

    #[test]
    fn a_ref_that_names_a_tag_follows_no_branch() {
        assert!(matches!(
            next_tag("branch main", "v1.0.0", &["v1.1.0"]),
            Err(Problem::FollowBranchUnsupported { on }) if on == "the source"
        ));
    }

    #[test]
    fn a_ref_that_names_a_tag_is_pinned_or_moves_to_the_newest() {
        for (policy, picked) in [
            (VersionPolicy::Latest, Some("v2.0.0")),
            (VersionPolicy::Pinned, None),
        ] {
            assert_eq!(
                TagPolicy::Version(policy)
                    .next_tag("v1.0.0", &refs(), "url")
                    .unwrap()
                    .as_deref(),
                picked
            );
        }
    }

    #[test]
    fn follow_with_no_match_names_the_directive() {
        for directive in ["branch dev", "regex x.*", "semver ^3"] {
            let Err(Problem::FollowNoMatch {
                directive: written, ..
            }) = next(directive, "")
            else {
                panic!("{directive}: expected FollowNoMatch");
            };
            assert_eq!(written, directive);
        }
    }

    #[test]
    fn an_invalid_directive_is_a_problem() {
        for directive in [
            "unknown foo",
            "branch",
            "regex",
            "semver",
            "nonsense",
            "branch  ",
            "regex [invalid",
            "semver not-a-requirement",
        ] {
            assert!(
                matches!(
                    FollowSpec::parse(directive),
                    Err(Problem::InvalidFollowDirective { .. })
                ),
                "{directive}"
            );
        }
    }

    #[test]
    fn latest_moves_to_the_newest_tag_and_pinned_stays() {
        assert_eq!(
            RefPolicy::Version(VersionPolicy::Latest)
                .next_ref("v1.0.0", &refs(), "url")
                .unwrap(),
            Some(NewRef::Tag("v2.0.0".to_string()))
        );
        assert_eq!(
            RefPolicy::Version(VersionPolicy::Latest)
                .next_ref("v2.0.0", &refs(), "url")
                .unwrap(),
            None
        );
        assert_eq!(
            RefPolicy::Version(VersionPolicy::Pinned)
                .next_ref("v1.0.0", &refs(), "url")
                .unwrap(),
            None
        );
    }
}
