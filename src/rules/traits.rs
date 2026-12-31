use std::fmt;

use crate::parser::{AttrError, NixNode, TextRange};
use crate::remote::{HashRequest, Remote};
use crate::rules::fetcher::Unreproducible;

/// One text-splice instruction: replace `range` with `replacement`. `field`
/// names the attribute written, as the diff shows it (e.g. `fetchgit.rev`).
/// Made only by [`Update::string_literal`].
#[derive(Debug, Clone)]
pub struct Update {
    field: String,
    replacement: String,
    range: TextRange,
}

impl Update {
    /// The attribute written, as the diff labels it: `{owner}.{key}`.
    #[must_use]
    pub fn field(&self) -> &str {
        &self.field
    }

    /// The Nix text written over [`Self::range`].
    #[must_use]
    pub fn replacement(&self) -> &str {
        &self.replacement
    }

    /// The bytes of the source the edit replaces.
    #[must_use]
    pub const fn range(&self) -> TextRange {
        self.range
    }

    /// The edit writing `value` as a Nix string literal over `range`, with
    /// `\`, `"` and `${` escaped, into attribute `key` of `owner` (a
    /// fetcher, a derivation function, a flake input). The diff labels it
    /// `{owner}.{key}`: `fetchgit.rev`, `mkDerivation.version`,
    /// `inputs.nixpkgs.ref`.
    #[must_use]
    pub fn string_literal(owner: &str, key: &str, value: &str, range: TextRange) -> Self {
        let escaped = value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace("${", "\\${");
        Self {
            field: format!("{owner}.{key}"),
            replacement: format!("\"{escaped}\""),
            range,
        }
    }
}

/// The updates of one source, applied together or not at all.
///
/// The diff shows them under `target` (the source's repository) when it has
/// one. A source whose hash cannot be computed has no group, so a ref never
/// moves without its hash.
#[derive(Debug, Clone)]
pub struct UpdateGroup {
    pub updates: Vec<Update>,
    pub target: Option<String>,
}

/// A source the rule could not check. Every problem fails the run and stops
/// `update` from writing any file; the rule still carries on with the other
/// sources, so one run reports every problem.
#[derive(Debug)]
pub enum Problem {
    /// The hash of a source could not be computed.
    HashPrefetchFailed {
        request: Box<HashRequest>,
        source: anyhow::Error,
    },

    /// `git ls-remote` of a repository failed.
    RefsUnavailable {
        git_url: String,
        source: anyhow::Error,
    },

    /// A `# follow:` directive (its text after `follow:`) matched no branch
    /// or tag.
    FollowNoMatch { git_url: String, directive: String },

    /// A `# follow:` directive has invalid syntax (e.g., bad semver requirement).
    InvalidFollowDirective {
        directive: String,
        source: anyhow::Error,
    },

    /// A `# follow:` directive on a `fetchpatch` or `fetchTarball` whose URL
    /// is no web URL of a known forge ([`crate::forge::WebUrl`]).
    FollowUnrecognizedUrl { url: String },

    /// A `# follow:` directive on a git fetcher with no `tag` or `rev`
    /// written out as a string, which an edit could replace.
    FollowWithoutRef { git_url: String, fetcher: String },

    /// A `# follow:` directive on a flake input with no ref it could move. `on`
    /// names the input and says why.
    FollowUnsupported { on: String },

    /// A `# follow:branch` directive on a source whose ref can only be the
    /// name of a tag: a `tag` attribute, a ref built from a derivation's
    /// `version`, or the URL of a release asset. `on` names the source.
    FollowBranchUnsupported { on: String },

    /// The tag a `# follow:` directive picked does not have the form of the
    /// ref a derivation builds from its `version` (`rev = "v${version}"`), so
    /// no version names it.
    FollowedTagUnwritable { git_url: String, tag: String },

    /// A flake input with a `ref` next to its `url` and no `type`, which Nix
    /// refuses.
    FlakeRefWithoutType { input: String },

    /// A new URL was found for a call that names its source in `urls`, which
    /// is not rewritten.
    UrlListNotRewritable { url: String, new_url: String },

    /// The source at `url` (or "the dependencies of" one, here and in the
    /// next three), whose hash is needed (it moves, or its hash is `""`), is
    /// fetched in a way this tool does not reproduce, so the hash
    /// it would compute could be wrong.
    HashNotReproducible { url: String, reason: Unreproducible },

    /// A hash is `""` but the call names no tag, rev or ref to hash.
    NothingToHash { url: String },

    /// The hash of the source at `url` is needed (it moves, or a hash is
    /// `""`), but its hash attribute `key` is set without a string literal
    /// (`hash = srcHash;`, `inherit hash;`), so no edit can update it.
    HashNotLiteral { url: String, key: &'static str },

    /// The hash of the source at `url` is needed, but the call sets `key`,
    /// which asks for a hash this tool does not compute: `sha1`, `sha512`,
    /// `outputHashAlgo` naming another algorithm, `builtins.fetchGit`'s
    /// `narHash`, or `cargoSha256`.
    HashNotComputed { url: String, key: &'static str },

    /// Where a call of `fetcher` fetches from cannot be read from its
    /// attributes.
    SourceUnreadable {
        fetcher: &'static str,
        reason: AttrError,
    },

    /// The source `url` at the `src` of a call of `function` would move to
    /// `new_url`, but the call's `version` names another ref than the source's,
    /// so the source would move without its version.
    SrcMovesWithoutVersion {
        url: String,
        new_url: String,
        function: String,
    },
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HashPrefetchFailed { request, source } => {
                write!(f, "could not prefetch hash for {request}: {source:#}")
            }
            Self::RefsUnavailable { git_url, source } => {
                write!(
                    f,
                    "could not list the refs of {git_url}: {source:#} (a `# pin` comment on the source leaves its version alone)"
                )
            }
            Self::FollowNoMatch { git_url, directive } => {
                write!(f, "'# follow:{directive}' matches nothing in {git_url}")
            }
            Self::InvalidFollowDirective { directive, source } => {
                write!(f, "invalid follow directive '{}': {:#}", directive, source)
            }
            Self::FollowUnrecognizedUrl { url } => write!(
                f,
                "cannot follow {url}: not a commit, compare or archive URL of a known forge, nor a .tar.gz of a GitHub release"
            ),
            Self::FollowWithoutRef { git_url, fetcher } => write!(
                f,
                "cannot follow {git_url}: the {fetcher} call has no tag or rev written as a string to move"
            ),
            Self::FollowUnsupported { on } => write!(
                f,
                "'# follow:' is not supported on {on}; remove it, or use '# pin' to keep the version"
            ),
            Self::FollowBranchUnsupported { on } => write!(
                f,
                "'# follow:branch' is not supported on {on}, whose ref names a tag; use '# follow:semver' or '# follow:regex', or '# pin' to keep the version"
            ),
            Self::FollowedTagUnwritable { git_url, tag } => write!(
                f,
                "cannot follow {git_url} to its tag {tag}: the ref is built from the derivation's version, and no version gives that tag"
            ),
            Self::FlakeRefWithoutType { input } => write!(
                f,
                "the flake input '{input}' sets `ref` next to `url`, which Nix refuses without `type`; write the ref as `?ref=` in the URL, or add `type = \"git\"`"
            ),
            Self::UrlListNotRewritable { url, new_url } => write!(
                f,
                "cannot update {url} to {new_url}: the call lists its source in `urls`, which is not rewritten; use `url`"
            ),
            Self::HashNotReproducible { url, reason } => write!(
                f,
                "cannot hash {url}: Nix's hash cannot be reproduced when {reason}"
            ),
            Self::NothingToHash { url } => write!(
                f,
                "cannot fill the empty hash of {url}: the call names no tag, rev or ref to hash"
            ),
            Self::HashNotLiteral { url, key } => write!(
                f,
                "cannot update {url}: {key} is not a string literal here, so it cannot be updated with the source"
            ),
            Self::HashNotComputed { url, key } => write!(
                f,
                "cannot update {url}: {key} asks for a hash this tool does not compute"
            ),
            Self::SourceUnreadable { fetcher, reason } => {
                write!(
                    f,
                    "cannot read where a {fetcher} call fetches from: {reason}"
                )
            }
            Self::SrcMovesWithoutVersion {
                url,
                new_url,
                function,
            } => write!(
                f,
                "cannot update {url} to {new_url}: it is the src of a {function} call whose version does not name its ref, so the source would move without its version"
            ),
        }
    }
}

/// Result of checking a single node against a rule.
pub struct CheckResult {
    pub groups: Vec<UpdateGroup>,
    pub problems: Vec<Problem>,
}

impl CheckResult {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            groups: Vec::new(),
            problems: Vec::new(),
        }
    }

    /// The result for one source: its edits as one group shown under
    /// `target`, or its problem.
    #[must_use]
    pub fn of_source(outcome: Result<Vec<Update>, Problem>, target: Option<String>) -> Self {
        match outcome {
            Ok(edits) if edits.is_empty() => Self::empty(),
            Ok(edits) => Self {
                groups: vec![UpdateGroup {
                    updates: edits,
                    target,
                }],
                problems: Vec::new(),
            },
            Err(problem) => Self {
                groups: Vec::new(),
                problems: vec![problem],
            },
        }
    }

    /// Adds the groups and problems of `other` after this result's own.
    pub fn extend(&mut self, other: Self) {
        self.groups.extend(other.groups);
        self.problems.extend(other.problems);
    }
}

pub trait UpdateRule: Send + Sync {
    fn matches(&self, node: &NixNode) -> bool;
    fn check(&self, node: &NixNode, remote: &dyn Remote) -> CheckResult;
}

pub struct RuleRegistry {
    rules: Vec<Box<dyn UpdateRule>>,
}

impl RuleRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self { rules: Vec::new() }
    }

    pub fn register_boxed(&mut self, rule: Box<dyn UpdateRule>) {
        self.rules.push(rule);
    }

    /// Every update group and problem of the file under `root`, in one
    /// traversal that hands each node to the rules that match it.
    #[must_use]
    pub fn check_all(
        &self,
        root: &NixNode,
        remote: &dyn Remote,
    ) -> (Vec<UpdateGroup>, Vec<Problem>) {
        let mut all = CheckResult::empty();
        for node in root.traverse() {
            for rule in &self.rules {
                if rule.matches(&node) {
                    all.extend(rule.check(&node, remote));
                }
            }
        }
        (all.groups, all.problems)
    }
}

impl Default for RuleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_string_literal_escapes_what_nix_would_read() {
        let update =
            Update::string_literal("o", "k", r#"a"b\c${d}$e"#, TextRange { start: 0, end: 0 });
        assert_eq!(update.replacement(), r#""a\"b\\c\${d}$e""#);
    }
}
