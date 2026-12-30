//! AST extraction: turning a `NODE_APPLY` into a `FetcherCall`, and placing
//! a fetcher call at the `src` of a derivation call.
//!
//! The `src` of a derivation an enabled rule moves (the rule of its
//! function is enabled and its `version` is version-shaped) moves with that
//! version: a git fetcher there is the derivation rule's, and a URL fetcher
//! there is read here and moves the version with its URL. The `src` of any
//! other derivation call is read here as pinned: an empty hash is filled
//! where the source is, and its ref or URL never moves.

use crate::parser::{NixNode, Scope};
use crate::rules::derivation::{self, Dependencies, DerivationVersion, MovingSrc};
use crate::rules::derivation_functions;
use crate::rules::follow::{RefPolicy, VersionPolicy};
use crate::rules::traits::Problem;

use super::attrs::{GitCall, UrlCall, read_git_call, read_url_call};
use super::kind::FetcherKind;

/// A fetcher call this rule reads, and what the comments on the call (and
/// on the derivation it is the `src` of) allow it to do.
pub(super) enum FetcherCall {
    Git(GitCall, RefPolicy),
    Url(UrlCall, Placement),
}

impl FetcherCall {
    /// The repository or URL the diff shows the call's edits under.
    pub(super) fn display_target(&self) -> String {
        match self {
            Self::Git(call, _) => call.source.repo.display_target(),
            Self::Url(call, _) => call.source.display_target(),
        }
    }
}

/// Where a URL fetcher call is, and so what moves its URL.
pub(super) enum Placement {
    /// Not the `src` of a derivation an enabled rule moves: the URL moves as
    /// the comments say (it is pinned at the `src` of any other derivation).
    Standalone(RefPolicy),
    /// The `src` of a derivation an enabled rule moves: the URL moves to the
    /// newest tag together with the derivation's `version`, unless pinned.
    SrcOf(SrcOf, VersionPolicy),
}

/// The derivation call a URL fetcher call is the `src` of.
pub(super) struct SrcOf {
    /// The function's short name, e.g. `mkDerivation`.
    pub(super) function: &'static str,
    pub(super) version: DerivationVersion,
    pub(super) dependencies: Option<Dependencies>,
}

/// The fetcher call `node` is, or `None` when it is no call this rule
/// reads: not a known fetcher, a source that needs evaluation to read (see
/// `attrs::read_git_call` and `attrs::read_url_call`), or a git fetcher at
/// the `src` of a derivation an enabled rule moves (`enabled` lists the
/// functions of the enabled derivation rules). A source that cannot be
/// read, an invalid `# follow:`, or a `# follow:` at the `src` of a
/// derivation call, is a problem.
pub(super) fn try_extract_call(
    node: &NixNode,
    enabled: &[&'static str],
) -> Option<Result<FetcherCall, Problem>> {
    let kind = FetcherKind::from_name(&node.apply_function_short_name()?)?;
    let arg = node.apply_argument()?;
    let site = Site::of(node, enabled);
    match (kind, site) {
        (FetcherKind::Git(_), Site::MovingSrc(..)) => None,
        (FetcherKind::Url(fetcher), Site::MovingSrc(owner, src_of)) => {
            Some(read_url_call(fetcher, &arg).transpose()?.and_then(|call| {
                let policy = RefPolicy::read_without_follow(
                    &[&arg, node, &owner.attr_set, &owner.call],
                    &derivation::src_description(kind.name(), owner.function),
                )?;
                Ok(FetcherCall::Url(call, Placement::SrcOf(src_of, policy)))
            }))
        }
        (kind, Site::Standalone) => read_standalone(kind, &arg, || RefPolicy::read(&[&arg, node])),
        (kind, Site::PinnedSrc(owner)) => read_standalone(kind, &arg, || {
            RefPolicy::read_without_follow(
                &[&arg, node, &owner.attr_set, &owner.call],
                &derivation::pinned_src_description(kind.name(), owner.function),
            )
            .map(|_| RefPolicy::Version(VersionPolicy::Pinned))
        }),
    }
}

/// The call of `kind` with argument `arg`, whose ref or URL moves as
/// `policy` reads it from the comments.
fn read_standalone(
    kind: FetcherKind,
    arg: &NixNode,
    policy: impl FnOnce() -> Result<RefPolicy, Problem>,
) -> Option<Result<FetcherCall, Problem>> {
    let call = match kind {
        FetcherKind::Git(fetcher) => read_git_call(fetcher, arg, &Scope::default())
            .transpose()?
            .and_then(|call| Ok(FetcherCall::Git(call, policy()?))),
        FetcherKind::Url(fetcher) => read_url_call(fetcher, arg)
            .transpose()?
            .and_then(|call| Ok(FetcherCall::Url(call, Placement::Standalone(policy()?)))),
    };
    Some(call)
}

/// Where a fetcher call sits.
enum Site {
    /// Not the `src` of a derivation call.
    Standalone,
    /// The `src` of a derivation an enabled rule moves.
    MovingSrc(OwningDerivation, SrcOf),
    /// The `src` of a derivation no enabled rule moves.
    PinnedSrc(OwningDerivation),
}

impl Site {
    /// Where the fetcher call `node` sits, when the derivation rules for
    /// `enabled` run.
    fn of(node: &NixNode, enabled: &[&'static str]) -> Self {
        let Some(owner) = OwningDerivation::of(node) else {
            return Self::Standalone;
        };
        match MovingSrc::of(&owner.call, enabled) {
            Some(moving) => {
                let dependencies = moving.dependencies();
                let src_of = SrcOf {
                    function: moving.function,
                    version: moving.version,
                    dependencies,
                };
                Self::MovingSrc(owner, src_of)
            }
            None => Self::PinnedSrc(owner),
        }
    }
}

/// A call of a function a derivation rule reads, and its argument.
struct OwningDerivation {
    call: NixNode,
    attr_set: NixNode,
    function: &'static str,
}

impl OwningDerivation {
    /// The derivation call whose `src` (see [`derivation::src_call`]) the
    /// fetcher call `node` is: a call of a function some derivation rule
    /// reads (`mkDerivation`, `buildRustPackage`, ...), whether or not that
    /// rule is enabled.
    fn of(node: &NixNode) -> Option<Self> {
        let mut call = node.parent()?;
        while call.kind() != rnix::SyntaxKind::NODE_APPLY {
            call = call.parent()?;
        }
        let attr_set = call.apply_argument_set()?.attr_set;
        (derivation::src_call(&attr_set).as_ref() == Some(node)).then_some(())?;
        let name = call.apply_function_short_name()?;
        let function = derivation_functions().find(|&function| function == name)?;
        Some(Self {
            call,
            attr_set,
            function,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::try_extract_call;
    use crate::parser::NixFile;
    use crate::rules::traits::Problem;

    /// What `try_extract_call` reads from the first call of `name` in
    /// `content`.
    fn extract(content: &str, name: &str) -> Option<Result<super::FetcherCall, Problem>> {
        let root = NixFile::parse(content).unwrap().root_node();
        let node = root
            .traverse()
            .find(|node| {
                node.kind() == rnix::SyntaxKind::NODE_APPLY
                    && node.apply_function_name().as_deref() == Some(name)
            })
            .unwrap();
        try_extract_call(&node, &["mkDerivation", "buildRustPackage"])
    }

    const FETCHGIT: &str = r#"fetchgit {
    url = "https://example.com/repo";
    rev = "v1.0.0";
    hash = "sha256-AAA=";
  }"#;

    #[test]
    fn a_git_fetcher_at_a_derivation_src_is_left_to_the_derivation_rules() {
        for derivation in [
            format!("stdenv.mkDerivation rec {{ version = \"1.0.0\"; src = {FETCHGIT}; }}"),
            format!("pkgs.stdenv.mkDerivation {{ version = \"1.0.0\"; src = ({FETCHGIT}); }}"),
            format!(
                "rustPlatform.buildRustPackage rec {{ version = \"1.0.0\"; src = {FETCHGIT}; }}"
            ),
            format!(
                "stdenv.mkDerivation (finalAttrs: {{ version = \"1.0.0\"; src = {FETCHGIT}; }})"
            ),
        ] {
            assert!(extract(&derivation, "fetchgit").is_none(), "{derivation}");
        }
    }

    #[test]
    fn a_git_fetcher_elsewhere_is_read() {
        for content in [
            format!("{{ src = {FETCHGIT}; }}"),
            format!("stdenv.mkDerivation rec {{ version = \"1.0.0\"; patches = {FETCHGIT}; }}"),
            format!("someOtherFunc rec {{ version = \"1.0.0\"; src = {FETCHGIT}; }}"),
        ] {
            assert!(
                matches!(extract(&content, "fetchgit"), Some(Ok(_))),
                "{content}"
            );
        }
    }

    #[test]
    fn an_interpolated_attribute_the_fetcher_takes_leaves_the_call_alone() {
        let content = r#"{ src = fetchgit { url = "https://example.com/${name}"; rev = "v1.0.0"; hash = "sha256-AAA="; }; }"#;
        assert!(extract(content, "fetchgit").is_none());
    }

    #[test]
    fn an_interpolated_attribute_the_fetcher_does_not_take_is_ignored() {
        let content = r#"{ src = fetchgit { url = "https://example.com/repo"; rev = "v1.0.0"; hash = "sha256-AAA="; name = "foo-${version}"; }; }"#;
        let Some(Ok(call)) = extract(content, "fetchgit") else {
            panic!("expected a call");
        };
        let super::FetcherCall::Git(call, _) = call else {
            panic!("expected a git call");
        };
        assert_eq!(call.parsed.string("rev"), Ok(Some("v1.0.0")));
    }

    #[test]
    fn a_url_fetcher_at_a_derivation_src_carries_the_derivation_version() {
        let content = r#"stdenv.mkDerivation rec {
  version = "1.0";
  src = fetchTarball { url = "https://github.com/o/r/archive/v1.0.tar.gz"; sha256 = ""; };
}"#;
        let Some(Ok(call)) = extract(content, "fetchTarball") else {
            panic!("expected a call");
        };
        let super::FetcherCall::Url(_, super::Placement::SrcOf(src_of, _)) = call else {
            panic!("expected the src of a derivation");
        };
        assert_eq!(src_of.function, "mkDerivation");
        assert_eq!(src_of.version.value, "1.0");
    }

    #[test]
    fn follow_on_a_url_fetcher_at_a_derivation_src_is_a_problem() {
        let content = r#"stdenv.mkDerivation rec {
  version = "1.0";
  src = fetchTarball { # follow:branch main
    url = "https://github.com/o/r/archive/v1.0.tar.gz"; sha256 = ""; };
}"#;
        assert!(matches!(
            extract(content, "fetchTarball"),
            Some(Err(Problem::FollowUnsupported { .. }))
        ));
    }
}
