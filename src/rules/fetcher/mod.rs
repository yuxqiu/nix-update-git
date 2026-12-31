use crate::parser::{NixNode, StrOrigin, StrValue, TextRange};
use crate::remote::Remote;
use crate::rules::traits::{CheckResult, UpdateRule};

use extract::FetcherCall;
use kind::GitFetcher;

mod attrs;
mod extract;
mod git;
pub(crate) mod hashing;
pub mod kind;
mod unreproducible;
mod url;

pub(crate) use attrs::{GitCall, RefAttr, RefValue, read_git_call};
pub(crate) use hashing::source_tree;
pub use unreproducible::Unreproducible;

/// Whether a written ref is a full commit id: a SHA-1 object name as `git
/// ls-remote` prints one, 40 lowercase hex digits, the form a followed
/// branch's commit is written in. This decides what the rules treat as a
/// pinned commit, not how a checkout fetches `rev` (`UserRev` in
/// nix-prefetch-git, which, as nixpkgs' `clone_user_rev`, fetches lowercase
/// hex of any length as a commit).
pub(crate) fn is_commit_hash(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// An attribute that names a git fetcher's ref.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefKey {
    Tag,
    Rev,
    /// `builtins.fetchGit`'s branch or ref.
    Ref,
}

impl RefKey {
    /// The attribute's name.
    pub(crate) const fn attr(self) -> &'static str {
        match self {
            Self::Tag => "tag",
            Self::Rev => "rev",
            Self::Ref => "ref",
        }
    }
}

/// The attributes that can name a git fetcher's ref, by precedence
/// `tag > rev > ref`: `tag` for every fetcher but `builtins.fetchGit`,
/// which refuses it (Nix: "input attribute 'tag' not supported by scheme
/// 'git'"), and `ref` only for `builtins.fetchGit`, the one fetcher that
/// takes it.
pub(crate) const fn ref_keys(fetcher: GitFetcher) -> &'static [RefKey] {
    match fetcher {
        GitFetcher::BuiltinsFetchGit => &[RefKey::Rev, RefKey::Ref],
        GitFetcher::Forge(_) | GitFetcher::FetchGit => &[RefKey::Tag, RefKey::Rev],
    }
}

/// A ref attribute written out as a string in the file.
pub(crate) struct WrittenRef {
    pub(crate) key: RefKey,
    pub(crate) value: String,
    pub(crate) range: TextRange,
}

impl WrittenRef {
    /// The call's ref attribute, when it is written out as a string.
    pub(crate) fn of(ref_attr: &RefAttr) -> Option<Self> {
        let RefValue::Str(StrValue {
            value,
            origin: StrOrigin::Written(range),
        }) = &ref_attr.value
        else {
            return None;
        };
        Some(Self {
            key: ref_attr.key,
            value: value.clone(),
            range: *range,
        })
    }

    /// The ref the source is at; `None` when it is written as `""`, which
    /// names none.
    pub(crate) fn current(&self) -> Option<&str> {
        (!self.value.is_empty()).then_some(self.value.as_str())
    }
}

/// The rule for fetcher calls. A fetcher at the `src` of a derivation call
/// is placed by whether the derivation rule of its function is enabled
/// (see `extract`).
pub struct FetcherRule {
    /// The functions of the enabled derivation rules.
    enabled_derivation_functions: Vec<&'static str>,
}

impl FetcherRule {
    #[must_use]
    pub const fn new(enabled_derivation_functions: Vec<&'static str>) -> Self {
        Self {
            enabled_derivation_functions,
        }
    }
}

impl UpdateRule for FetcherRule {
    fn matches(&self, node: &NixNode) -> bool {
        node.kind() == rnix::SyntaxKind::NODE_APPLY
    }

    fn check(&self, node: &NixNode, remote: &dyn Remote) -> CheckResult {
        let call = match extract::try_extract_call(node, &self.enabled_derivation_functions) {
            None => return CheckResult::empty(),
            Some(Err(problem)) => return CheckResult::of_source(Err(problem), None),
            Some(Ok(call)) => call,
        };
        let outcome = match &call {
            FetcherCall::Git(git_call, policy) => git::check(remote, git_call, policy),
            FetcherCall::Url(url_call, policy, src_of) => {
                url::check(remote, url_call, policy, src_of.as_ref())
            }
        };
        CheckResult::of_source(outcome, Some(call.display_target()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_commit_hash_valid() {
        assert!(is_commit_hash("4f56fd184ef6020626492a6f954a486d54f8b7ba"));
        assert!(is_commit_hash("0000000000000000000000000000000000000000"));
    }

    #[test]
    fn test_is_commit_hash_invalid() {
        assert!(!is_commit_hash("v1.0.0"));
        assert!(!is_commit_hash("main"));
        assert!(!is_commit_hash("short"));
        assert!(!is_commit_hash("4f56fd184ef6020626492a6f954a486d54f8b7ba0"));
        assert!(!is_commit_hash("4f56fd184ef6020626492a6f954a486d54f8b7b"));
        assert!(!is_commit_hash("4F56FD184EF6020626492A6F954A486D54F8B7BA"));
    }
}
