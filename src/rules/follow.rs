//! What the comments on a source allow its ref to do (`# pin`, `# follow:`),
//! and where a ref moves under that policy.

use crate::parser::NixNode;
use crate::remote::{NewRef, RefKind, RefTemplate, Refs, VersionTag, without_tag_namespace};
use crate::rules::traits::Problem;
use crate::utils::{VersionDetector, is_commit_hash};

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

    /// The source of a call of `fetcher` with its `policy`, or `None` when
    /// it is not read (`Ok(None)`: it needs evaluation, is not given by a set
    /// written out, or is no git repository). A `# follow:` on such a source is a problem.
    pub fn of_source<T>(
        source: Result<Option<T>, Problem>,
        policy: Result<Self, Problem>,
        fetcher: &str,
    ) -> Option<Result<(T, Self), Problem>> {
        match (source, policy) {
            (Err(problem), _) | (_, Err(problem)) => Some(Err(problem)),
            (Ok(Some(source)), Ok(policy)) => Some(Ok((source, policy))),
            (Ok(None), Ok(Self::Follow(_))) => Some(Err(Problem::FollowUnsupported {
                on: format!(
                    "a {fetcher} call this tool cannot read: its argument is not a set written out, its source needs evaluation, or it fetches no git repository"
                ),
            })),
            (Ok(None), Ok(Self::Version(_))) => None,
        }
    }

    /// The tag a source at the ref `current` is at, or `None` at a commit or a
    /// branch. A version ref that moves to newer tags is a tag's, whether or
    /// not the repository still has it.
    pub fn current_tag<'a>(&self, current: &'a str, refs: &Refs) -> Option<&'a str> {
        let name = without_tag_namespace(current);
        match self {
            Self::Follow(_) if refs.tag_sha(name).is_none() => None,
            _ => Some(name),
        }
    }

    /// What a source at the ref `current`, with or without `refs/tags/`, moves
    /// to, from the refs of its repository at `git_url`; `None` when it stays. A `# follow:` says
    /// where the source is, so it always gives one, which may be older than
    /// `current` or `current` itself. A `# follow:semver` keeps the prefix of
    /// a `current` that is a version tag: `lib-v1.0.0` moves to no
    /// `cli-v1.1.0`, and `v1.0.0` to no `1.1.0`.
    ///
    /// Without a `# follow:`, a `current` that names a branch and no tag stays.
    /// One that can only name a tag is given in full ([`crate::remote::full_tag`]).
    ///
    /// Only a tag `template` can name is picked, by the version it then has:
    /// the text around it says nothing about which is newer.
    pub fn target(
        &self,
        current: &str,
        template: &RefTemplate,
        refs: &Refs,
        git_url: &str,
    ) -> Result<Option<Target>, Problem> {
        // A branch may be named like a version (`release-1.0`).
        let at_branch = refs.branch_sha(current).is_some() && refs.tag_sha(current).is_none();
        let current = without_tag_namespace(current);
        match self {
            Self::Version(VersionPolicy::Pinned) => Ok(None),
            Self::Version(VersionPolicy::Latest) if at_branch => Ok(None),
            Self::Version(VersionPolicy::Latest) => Ok(template
                .version_in(current)
                .and_then(|version| refs.newer_tag(version, template))
                .map(Target::from)),
            Self::Follow(spec) => spec.target(current, template, refs, git_url).map(Some),
        }
    }
}

/// What a source moves to: a tag or the head of a branch, by its name and
/// its commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Tag { name: String, sha: String },
    Branch { name: String, sha: String },
}

impl From<VersionTag<'_>> for Target {
    fn from(tag: VersionTag) -> Self {
        Self::Tag {
            name: tag.name.to_string(),
            sha: tag.sha.to_string(),
        }
    }
}

impl Target {
    pub fn sha(&self) -> &str {
        match self {
            Self::Tag { sha, .. } | Self::Branch { sha, .. } => sha,
        }
    }

    /// The ref to write in place of `written` where the file is what pins the
    /// source. A tag keeps the form written: its commit in place of a
    /// commit, `refs/tags/<tag>` in place of a full ref, its name in place of
    /// anything else. A branch is written as its commit, since its name would
    /// pin nothing.
    pub fn in_place_of(&self, written: &str) -> NewRef {
        match self {
            Self::Tag { name, .. } if written.starts_with("refs/") => {
                NewRef::Tag(format!("{}{name}", RefKind::Tag.namespace()))
            }
            Self::Tag { name, .. } if !is_commit_hash(written) => NewRef::Tag(name.clone()),
            Self::Tag { .. } | Self::Branch { .. } => NewRef::Commit(self.sha().to_string()),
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

/// A `# follow:` directive.
pub enum FollowSpec {
    /// `branch NAME`: the head of the branch.
    Branch(String),
    /// `regex PATTERN` or `semver REQUIREMENT`: the newest tag it matches.
    Tag(TagSpec),
}

/// A `# follow:` directive that picks a tag: its text after `follow:`, and
/// the tags it matches.
pub struct TagSpec {
    written: String,
    pattern: TagPattern,
}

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

    /// What this directive picks for a source at `current` (see
    /// [`RefPolicy::target`]). No match is a problem naming the repository
    /// `git_url`.
    fn target(
        &self,
        current: &str,
        template: &RefTemplate,
        refs: &Refs,
        git_url: &str,
    ) -> Result<Target, Problem> {
        let no_match = |directive: String, template: &RefTemplate| Problem::FollowNoMatch {
            git_url: git_url.to_string(),
            directive,
            template: template.clone(),
        };
        match self {
            Self::Branch(branch) => refs
                .branch_sha(branch)
                .map(|sha| Target::Branch {
                    name: branch.clone(),
                    sha: sha.to_string(),
                })
                .ok_or_else(|| no_match(format!("branch {branch}"), &RefTemplate::default())),
            Self::Tag(spec) => spec
                .newest(current, template, refs)
                .map(Target::from)
                .ok_or_else(|| no_match(spec.written.clone(), template)),
        }
    }
}

impl TagSpec {
    /// The newest tag this directive matches that `template` can name.
    fn newest<'a>(
        &self,
        current: &str,
        template: &RefTemplate,
        refs: &'a Refs,
    ) -> Option<VersionTag<'a>> {
        let tags = refs.version_tags(template);
        match &self.pattern {
            TagPattern::Regex(regex) => tags
                .filter(|tag| regex.is_match(tag.name))
                .max_by(|a, b| VersionDetector::compare(a.version, b.version)),
            TagPattern::Semver(requirement) => {
                let kept_prefix = template
                    .version_in(current)
                    .filter(|version| {
                        VersionDetector::is_version(version) && refs.tag_sha(current).is_some()
                    })
                    .map(|version| VersionDetector::split_prefix(version).0);
                tags.filter(|tag| {
                    kept_prefix
                        .is_none_or(|prefix| VersionDetector::split_prefix(tag.version).0 == prefix)
                })
                // The template may hold a part of the number: `"v${version}.0"`.
                .filter_map(|tag| {
                    let version = tag_semver(tag.version).or_else(|| tag_semver(tag.name))?;
                    Some((version, tag))
                })
                .filter(|(version, _)| requirement.matches(version))
                .max_by(|(a, _), (b, _)| a.cmp(b))
                .map(|(_, tag)| tag)
            }
        }
    }
}

/// The semantic version a tag names, after its prefix (such as `v`).
fn tag_semver(tag: &str) -> Option<semver::Version> {
    semver::Version::parse(VersionDetector::split_prefix(tag).1).ok()
}

#[cfg(test)]
mod tests {
    use super::{FollowSpec, RefPolicy, VersionPolicy};
    use crate::remote::{GitRef, NewRef, RefKind, RefTemplate, Refs};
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

    /// What `directive` writes in place of `current`.
    fn next(directive: &str, current: &str) -> Result<NewRef, Problem> {
        let target = follow(directive).target(current, &RefTemplate::default(), &refs(), "url")?;
        Ok(target.unwrap().in_place_of(current))
    }

    fn commit(sha: &str) -> NewRef {
        NewRef::Commit(sha.to_string())
    }

    fn tag(name: &str) -> NewRef {
        NewRef::Tag(name.to_string())
    }

    const SHA: &str = "ffffffffffffffffffffffffffffffffffffffff";

    #[test]
    fn a_branch_named_like_a_version_stays_unless_a_tag_has_its_name() {
        let branch = git_ref(RefKind::Branch, "release-1.0", "bbbb");
        let newer = git_ref(RefKind::Tag, "release-1.1", "1100");
        let latest = |refs: Vec<GitRef>| {
            RefPolicy::Version(VersionPolicy::Latest)
                .target(
                    "release-1.0",
                    &RefTemplate::default(),
                    &Refs::new(refs),
                    "url",
                )
                .unwrap()
                .map(|target| target.sha().to_string())
        };
        assert_eq!(latest(vec![branch.clone(), newer.clone()]), None);
        let full = RefPolicy::Version(VersionPolicy::Latest).target(
            "refs/tags/release-1.0",
            &RefTemplate::default(),
            &Refs::new(vec![branch.clone(), newer.clone()]),
            "url",
        );
        assert_eq!(full.unwrap().unwrap().sha(), "1100");
        let tag = git_ref(RefKind::Tag, "release-1.0", "1000");
        assert_eq!(latest(vec![branch, tag, newer]).as_deref(), Some("1100"));
    }

    #[test]
    fn semver_reads_a_number_the_template_holds_a_part_of() {
        let template = RefTemplate {
            prefix: "v".to_string(),
            suffix: ".0".to_string(),
        };
        let target = follow("semver ^1").target("v1.0.0", &template, &refs(), "url");
        assert_eq!(target.unwrap().unwrap().sha(), "1222");
    }

    #[test]
    fn a_missing_branch_is_not_put_down_to_the_form_of_the_ref() {
        let template = RefTemplate {
            prefix: "v".to_string(),
            suffix: String::new(),
        };
        let problem = follow("branch nope").target("v1.0.0", &template, &refs(), "url");
        assert_eq!(
            problem.unwrap_err().to_string(),
            "'# follow:branch nope' matches nothing in url"
        );
    }

    #[test]
    fn a_followed_branch_is_written_as_the_commit_of_its_head() {
        for current in [SHA, "v1.0.0", "main", ""] {
            assert_eq!(next("branch main", current).unwrap(), commit("aaaa"));
        }
    }

    #[test]
    fn a_followed_tag_keeps_the_form_of_the_ref() {
        assert_eq!(next("semver ^1", SHA).unwrap(), commit("1222"));
        for current in ["v1.0.0", "main", ""] {
            assert_eq!(next("semver ^1", current).unwrap(), tag("v1.2.0"));
        }
    }

    #[test]
    fn follow_regex_matches_the_whole_tag() {
        assert_eq!(next("regex v1\\..*", "").unwrap(), tag("v1.2.0"));
        assert!(matches!(
            next("regex v[0-9]+\\.[0-9]+", ""),
            Err(Problem::FollowNoMatch { .. })
        ));
    }

    #[test]
    fn follow_semver_picks_the_newest_matching_tag() {
        for (directive, picked) in [
            ("semver ^1", "v1.2.0"),
            ("semver 0.1", "0.1.5"),
            ("semver >1.0.0", "v2.0.0"),
        ] {
            assert_eq!(next(directive, "").unwrap(), tag(picked), "{directive}");
        }
    }

    /// The tag `directive` picks among `tags` for a source at `current`.
    fn next_tag(directive: &str, current: &str, tags: &[&str]) -> Result<String, Problem> {
        let refs = Refs::new(
            tags.iter()
                .map(|tag| git_ref(RefKind::Tag, tag, "1111"))
                .collect(),
        );
        let target = follow(directive)
            .target(current, &RefTemplate::default(), &refs, "url")?
            .unwrap();
        Ok(target.in_place_of(current).name().to_string())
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
            ("semver ^1.0", "v1.0.0", "v1.2.0"),
            ("semver ^1.0", "v1.2.0", "v1.2.0"),
            // The directive says where the ref is, so it can move back.
            ("semver ^1.0", "v2.0.0", "v1.2.0"),
            ("semver ^1.0", "lib-v1.0.0", "lib-v1.8.0"),
            (
                "semver ^1.0",
                "refs/tags/lib-v1.0.0",
                "refs/tags/lib-v1.8.0",
            ),
            ("semver ^1.0", "main", "1.9.0"),
            // A branch, for all that it looks like a version.
            ("semver ^1.0", "release-1.x", "1.9.0"),
            ("regex v1\\..*", "v1.0.0", "v1.2.0"),
            // A pattern matches the whole tag, so it can change the prefix.
            ("regex lib-v.*", "v1.0.0", "lib-v1.8.0"),
        ] {
            assert_eq!(
                next_tag(directive, current, &tags).unwrap(),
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
        let target = |policy, current| {
            RefPolicy::Version(policy)
                .target(current, &RefTemplate::default(), &refs(), "url")
                .unwrap()
                .map(|target| target.in_place_of(current))
        };
        assert_eq!(target(VersionPolicy::Latest, "v1.0.0"), Some(tag("v2.0.0")));
        assert_eq!(target(VersionPolicy::Latest, "v2.0.0"), None);
        assert_eq!(target(VersionPolicy::Pinned, "v1.0.0"), None);
    }
}
