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
            Self::Version(VersionPolicy::Pinned) => Ok(None),
            Self::Version(VersionPolicy::Latest) => Ok(refs.newer_tag(current).map(NewRef::Tag)),
            Self::Follow(spec) => spec
                .pick(refs, git_url)
                .map(|sha| (sha != current).then_some(NewRef::Commit(sha))),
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

/// A `# follow:` directive: its text after `follow:`, and what it picks.
pub struct FollowSpec {
    written: String,
    target: FollowTarget,
}

enum FollowTarget {
    Branch(String),
    /// Matches the whole tag name.
    Regex(regex::Regex),
    Semver(semver::VersionReq),
}

impl FollowSpec {
    /// Parses the text after `# follow:`.
    fn parse(directive: &str) -> Result<Self, Problem> {
        FollowTarget::parse(directive)
            .map(|target| Self {
                written: directive.to_string(),
                target,
            })
            .map_err(|source| Problem::InvalidFollowDirective {
                directive: directive.to_string(),
                source,
            })
    }

    /// The commit this directive picks from a repository's refs: the head of
    /// the branch, or the newest tag matching the pattern or requirement.
    fn pick(&self, refs: &Refs, git_url: &str) -> Result<String, Problem> {
        let picked = match &self.target {
            FollowTarget::Branch(branch) => refs.branch_sha(branch),
            FollowTarget::Regex(regex) => refs
                .tags()
                .filter(|(name, _)| regex.is_match(name))
                .max_by(|(a, _), (b, _)| VersionDetector::compare(a, b))
                .map(|(_, sha)| sha),
            FollowTarget::Semver(requirement) => refs
                .tags()
                .filter_map(|(name, sha)| Some((tag_semver(name)?, sha)))
                .filter(|(version, _)| requirement.matches(version))
                .max_by(|(a, _), (b, _)| a.cmp(b))
                .map(|(_, sha)| sha),
        };
        picked
            .map(str::to_string)
            .ok_or_else(|| Problem::FollowNoMatch {
                git_url: git_url.to_string(),
                directive: self.written.clone(),
            })
    }
}

impl FollowTarget {
    fn parse(directive: &str) -> anyhow::Result<Self> {
        let (kind, rest) = directive.split_once(' ').unwrap_or((directive, ""));
        let value = || match rest.trim() {
            "" => Err(anyhow::anyhow!("'{kind}' needs a value")),
            value => Ok(value),
        };
        Ok(match kind {
            "branch" => Self::Branch(value()?.to_string()),
            "regex" => {
                let pattern = value()?;
                Self::Regex(
                    regex::Regex::new(&format!("^(?:{pattern})$"))
                        .map_err(|e| anyhow::anyhow!("invalid regex '{pattern}': {e:#}"))?,
                )
            }
            "semver" => {
                let requirement = value()?;
                Self::Semver(semver::VersionReq::parse(requirement).map_err(|e| {
                    anyhow::anyhow!("invalid semver requirement '{requirement}': {e:#}")
                })?)
            }
            other => anyhow::bail!("expected branch, regex or semver, found '{other}'"),
        })
    }
}

/// The semantic version a tag names, after its prefix (such as `v`).
fn tag_semver(tag: &str) -> Option<semver::Version> {
    semver::Version::parse(VersionDetector::split_prefix(tag).1).ok()
}

#[cfg(test)]
mod tests {
    use super::{FollowSpec, RefPolicy, VersionPolicy};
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
