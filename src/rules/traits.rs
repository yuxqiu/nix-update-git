use std::fmt;

use crate::parser::{NixNode, TextRange};

/// One text-splice instruction: replace `range` with `replacement`.
///
/// Pure patch-application data — no provenance (which rule produced it) or
/// display (what to show a user) concerns; those are group-level facts, see
/// `UpdateGroup`.
#[derive(Debug, Clone)]
pub struct Update {
    pub field: String,
    pub replacement: String,
    pub range: TextRange,
}

impl Update {
    pub fn new(field: impl Into<String>, replacement: impl Into<String>, range: TextRange) -> Self {
        Self {
            field: field.into(),
            replacement: replacement.into(),
            range,
        }
    }
}

/// A group of updates that must be applied atomically.
///
/// If any update in the group depends on a computation that fails
/// (e.g., hash prefetch in flaky network), the entire group is discarded
/// to avoid leaving the file in an inconsistent state.
///
/// `rule_name` and `target` live here, not on `Update`: every update in a
/// group is produced by the same rule and shares the same display target,
/// so storing them per-update would just be the same string copied onto
/// every member of the group. `rule_name` is filled in once by
/// `RuleRegistry::check_all` (the only place that knows which rule a group
/// came from); `target` is filled in by the rule itself, when it has one.
#[derive(Debug, Clone)]
pub struct UpdateGroup {
    pub updates: Vec<Update>,
    pub rule_name: String,
    pub target: Option<String>,
}

impl UpdateGroup {
    #[must_use]
    pub const fn new(updates: Vec<Update>) -> Self {
        Self {
            updates,
            rule_name: String::new(),
            target: None,
        }
    }

    #[must_use]
    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.updates.is_empty()
    }
}

/// Problems found while checking a rule.
///
/// The rule skips the update concerned and carries on, so one bad source
/// never stops the others from being checked. Whether the problem also
/// fails the run is [`CheckWarning::fails_run`].
#[derive(Debug)]
pub enum CheckWarning {
    /// Failed to prefetch/compute a hash for a fetcher call.
    HashPrefetchFailed {
        url: String,
        rev: String,
        source: anyhow::Error,
    },

    /// A `# follow:` directive could not be resolved due to an I/O error.
    FollowResolutionFailed {
        git_url: String,
        source: anyhow::Error,
    },

    /// A `# follow:branch` found no matching branch.
    FollowBranchNotFound { git_url: String, branch: String },

    /// A `# follow:regex` found no matching tags.
    FollowRegexNoMatch { git_url: String, pattern: String },

    /// A `# follow:semver` found no matching tags.
    FollowSemverNoMatch {
        git_url: String,
        requirement: String,
    },

    /// A `# follow:` directive has invalid syntax (e.g., bad semver requirement).
    InvalidFollowDirective {
        directive: String,
        source: anyhow::Error,
    },
}

impl CheckWarning {
    /// Whether this problem fails the run (exit status 1). A failed request
    /// (`git ls-remote`, or the hash prefetch) leaves the source unchecked:
    /// reporting it only as a warning would make an unreachable forge look
    /// like "no update". The other problems are answers about the source
    /// itself (no matching branch or tag, a bad directive) and stay
    /// warnings.
    #[must_use]
    pub const fn fails_run(&self) -> bool {
        match self {
            Self::HashPrefetchFailed { .. } | Self::FollowResolutionFailed { .. } => true,
            Self::FollowBranchNotFound { .. }
            | Self::FollowRegexNoMatch { .. }
            | Self::FollowSemverNoMatch { .. }
            | Self::InvalidFollowDirective { .. } => false,
        }
    }
}

impl fmt::Display for CheckWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HashPrefetchFailed { url, rev, source } => {
                if rev.is_empty() {
                    write!(f, "could not prefetch hash for {}: {:#}", url, source)
                } else {
                    write!(
                        f,
                        "could not prefetch hash for {} @ {}: {:#}",
                        url, rev, source
                    )
                }
            }
            Self::FollowResolutionFailed { git_url, source } => {
                write!(f, "could not resolve follow for {}: {:#}", git_url, source)
            }
            Self::FollowBranchNotFound { git_url, branch } => {
                write!(f, "could not find branch '{}' for {}", branch, git_url)
            }
            Self::FollowRegexNoMatch { git_url, pattern } => {
                write!(f, "no tags matching regex '{}' for {}", pattern, git_url)
            }
            Self::FollowSemverNoMatch {
                git_url,
                requirement,
            } => {
                write!(
                    f,
                    "no tags matching semver '{}' for {}",
                    requirement, git_url
                )
            }
            Self::InvalidFollowDirective { directive, source } => {
                write!(f, "invalid follow directive '{}': {:#}", directive, source)
            }
        }
    }
}

/// Result of checking a single node against a rule.
pub struct CheckResult {
    pub groups: Vec<UpdateGroup>,
    pub warnings: Vec<CheckWarning>,
}

impl CheckResult {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            groups: Vec::new(),
            warnings: Vec::new(),
        }
    }
    #[must_use]
    pub const fn with_warnings(warnings: Vec<CheckWarning>) -> Self {
        Self {
            groups: Vec::new(),
            warnings,
        }
    }
}

pub trait UpdateRule: Send + Sync {
    fn name(&self) -> &str;
    fn matches(&self, node: &NixNode) -> bool;
    fn check(&self, node: &NixNode) -> CheckResult;
}

pub struct RuleRegistry {
    rules: Vec<Box<dyn UpdateRule>>,
}

impl RuleRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self { rules: Vec::new() }
    }

    pub fn register<R: UpdateRule + 'static>(&mut self, rule: R) {
        self.rules.push(Box::new(rule));
    }

    pub fn register_boxed(&mut self, rule: Box<dyn UpdateRule>) {
        self.rules.push(rule);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    #[must_use]
    pub fn check_all(
        &self,
        root: &NixNode,
    ) -> (Vec<(String, Vec<UpdateGroup>)>, Vec<CheckWarning>) {
        let mut results = Vec::new();
        let mut all_warnings = Vec::new();
        for node in root.traverse() {
            for rule in &self.rules {
                if rule.matches(&node) {
                    let CheckResult { groups, warnings } = rule.check(&node);
                    all_warnings.extend(warnings);
                    if !groups.is_empty() {
                        let rule_name = rule.name().to_string();
                        let mut groups = groups;
                        for group in &mut groups {
                            group.rule_name.clone_from(&rule_name);
                        }
                        results.push((rule_name, groups));
                    }
                }
            }
        }
        (results, all_warnings)
    }
}

impl Default for RuleRegistry {
    fn default() -> Self {
        Self::new()
    }
}
