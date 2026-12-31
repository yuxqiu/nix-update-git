//! AST extraction: turning `rec { version = "..."; src = fetchX { ... }; }`
//! (or a lambda-wrapped equivalent) into a `DerivationCall`.

use crate::parser::{NixNode, Scope, StrOrigin, StrValue, TextRange};
use crate::remote::RefTemplate;
use crate::rules::derivation::{Dependencies, DerivationVersion, MovingSrc};
use crate::rules::fetcher::kind::FetcherKind;
use crate::rules::fetcher::{GitCall, RefAttr, RefKey, RefValue, WrittenRef, read_git_call};
use crate::rules::follow::RefPolicy;
use crate::rules::traits::Problem;
use crate::utils::is_commit_hash;

/// A derivation call this rule reads: `version`, and the git fetcher call
/// of its `src`.
pub(super) struct DerivationCall {
    /// The function as the rule names it, e.g. `mkDerivation`.
    pub(super) function: &'static str,
    pub(super) version: Option<DerivationVersion>,
    pub(super) source_ref: SourceRef,
    /// The git fetcher call at `src`.
    pub(super) src: GitCall,
    pub(super) policy: RefPolicy,
    pub(super) dependencies: Option<Dependencies>,
}

/// The fetcher's ref attribute and how it relates to the
/// derivation's `version`.
pub(super) enum SourceRef {
    Missing,
    /// A ref no edit can move: a value resolved from other attributes, or
    /// the `ref` of `builtins.fetchGit`.
    Fixed(String),
    /// A ref written out as a plain string, which an edit can replace.
    Written(WrittenKind, WrittenRef),
    /// A ref built from `version`, which moves with it
    /// (`rev = version`, `finalAttrs.version`, or a string interpolating it,
    /// e.g. `"v${version}"`).
    FromVersion(RefTemplate),
}

/// What a ref written out as a plain string holds.
pub(super) enum WrittenKind {
    Commit,
    /// `""`, filled with the version.
    Empty,
    /// A name: a tag, or a branch.
    Name,
}

/// The derivation call `node` is when it calls one of `functions` with a git
/// fetcher `src`, or `None` when it is no call this rule reads (a source that
/// needs evaluation to read included). A source that cannot be read, an
/// invalid `# follow:`, or one on a source that is not read, is a problem.
pub(super) fn try_extract_call(
    functions: &[&'static str],
    node: &NixNode,
) -> Option<Result<DerivationCall, Problem>> {
    let moving = MovingSrc::of(node, functions)?;
    let FetcherKind::Git(fetcher) =
        FetcherKind::from_name(&moving.src.apply_function_short_name()?)?
    else {
        return None;
    };
    let scope = moving.scope();
    let src = moving
        .src
        .apply_argument()
        .map_or(Ok(None), |arg| read_git_call(fetcher, &arg, &scope));
    let read = RefPolicy::of_source(src, moving.policy(), fetcher.name())?;
    Some(read.map(|(src, policy)| {
        let dependencies = moving.dependencies(&policy);
        let source_ref = src
            .source
            .ref_attr
            .as_ref()
            .map_or(SourceRef::Missing, |ref_attr| {
                classify_ref(ref_attr, &scope)
            });
        DerivationCall {
            function: moving.function,
            version: moving.version,
            source_ref,
            src,
            policy,
            dependencies,
        }
    }))
}

/// How the fetcher's ref attribute relates to the derivation's `version`, with
/// the variables of `scope`.
fn classify_ref(ref_attr: &RefAttr, scope: &Scope) -> SourceRef {
    let key = ref_attr.key;
    if key == RefKey::Ref {
        // `builtins.fetchGit`'s `ref` never moves (see `GitCall::new_ref`).
        return match &ref_attr.value {
            RefValue::Str(StrValue { value, .. }) => SourceRef::Fixed(value.clone()),
            RefValue::Template(node) => fixed_template(node, scope),
        };
    }
    match &ref_attr.value {
        RefValue::Str(StrValue {
            origin: StrOrigin::Variable(name),
            ..
        }) if scope.version_vars.contains_key(name) => {
            SourceRef::FromVersion(RefTemplate::default())
        }
        RefValue::Str(StrValue {
            value,
            origin: StrOrigin::Written(range),
        }) => written_ref(key, value, *range),
        RefValue::Str(StrValue { value, .. }) => SourceRef::Fixed(value.clone()),
        // A string that interpolates no version (`"${pname}-stable"`) does
        // not move with it.
        RefValue::Template(node) => scope
            .version_vars
            .keys()
            .find_map(|var| node.interpolated_var_affixes(var, &scope.vars))
            .map_or_else(
                || fixed_template(node, scope),
                |(prefix, suffix)| SourceRef::FromVersion(RefTemplate { prefix, suffix }),
            ),
    }
}

/// A string template that names no version: the ref it spells out with the
/// variables of `scope`, or `Missing` when it needs any other expression.
fn fixed_template(node: &NixNode, scope: &Scope) -> SourceRef {
    node.interpolated_string_content(&scope.vars)
        .map_or(SourceRef::Missing, SourceRef::Fixed)
}

/// A ref written out as `value`.
fn written_ref(key: RefKey, value: &str, range: TextRange) -> SourceRef {
    let kind = if value.is_empty() {
        WrittenKind::Empty
    } else if is_commit_hash(value) {
        WrittenKind::Commit
    } else {
        WrittenKind::Name
    };
    SourceRef::Written(
        kind,
        WrittenRef {
            key,
            value: value.to_string(),
            range,
        },
    )
}
