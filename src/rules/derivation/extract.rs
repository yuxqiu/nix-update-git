//! AST extraction: turning `rec { version = "..."; src = fetchX { ... }; }`
//! (or a lambda-wrapped equivalent) into a `DerivationCall`.

use std::collections::HashMap;

use crate::parser::{NixNode, Scope, StrOrigin, StrValue, TextRange};
use crate::rules::derivation::{Dependencies, DerivationVersion, MovingSrc};
use crate::rules::fetcher::kind::FetcherKind;
use crate::rules::fetcher::{
    GitCall, RefAttr, RefKey, RefValue, WrittenRef, is_commit_hash, read_git_call,
};
use crate::rules::follow::RefPolicy;
use crate::rules::traits::Problem;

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
    /// A ref built from `version`, which moves with it.
    FromVersion(VersionRef),
}

/// What a ref written out as a plain string holds.
pub(super) enum WrittenKind {
    /// `version` itself (`rev = "v1.2"` beside `version = "v1.2"`).
    Version,
    Commit,
    /// `""`, filled with the version.
    Empty,
    /// Anything else: a branch, or a version other than `version`. Only a
    /// `# follow:` moves it.
    Other,
}

/// How a ref is built from `version`.
pub(super) enum VersionRef {
    /// `rev = version` (or `finalAttrs.version`).
    Ident,
    /// A string interpolating the version, e.g. `"v${version}"`.
    Template(VersionTemplate),
}

/// A ref written as a string around the version, e.g. `"v${version}"`.
pub(super) struct VersionTemplate {
    node: NixNode,
    /// The variable naming the version (`version`, `finalAttrs.version`).
    version_var: String,
    /// The values of the other variables the string may interpolate.
    vars: HashMap<String, String>,
}

impl VersionTemplate {
    /// The ref the template names when the version is `version`.
    pub(super) fn ref_for(&self, version: &str) -> Option<String> {
        let mut vars = self.vars.clone();
        vars.insert(self.version_var.clone(), version.to_string());
        self.node.interpolated_string_content(&vars)
    }

    /// The version inside `tag`, read through the template (`"v${version}"`
    /// reads `1.2` from `v1.2`).
    pub(super) fn version_in(&self, tag: &str) -> Option<String> {
        let (prefix, suffix) = self
            .node
            .interpolated_var_affixes(&self.version_var, &self.vars)?;
        let middle = tag.strip_prefix(&prefix)?.strip_suffix(&suffix)?;
        (!middle.is_empty()).then(|| middle.to_string())
    }
}

/// The derivation call `node` is when it calls one of `functions` with a git
/// fetcher `src`, or `None` when it is no call this rule reads (a source that
/// needs evaluation to read included). A source that cannot be read, or an
/// invalid `# follow:`, is a problem.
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
    let src = read_git_call(fetcher, &moving.src.apply_argument()?, &scope).transpose()?;
    Some(src.and_then(|src| {
        let policy = moving.policy(node)?;
        let dependencies = moving.dependencies();
        let version = moving
            .version
            .as_ref()
            .map(|version| version.value.as_str());
        let source_ref = src
            .source
            .ref_attr
            .as_ref()
            .map_or(SourceRef::Missing, |ref_attr| {
                classify_ref(ref_attr, &scope, version)
            });
        Ok(DerivationCall {
            function: moving.function,
            version: moving.version,
            source_ref,
            src,
            policy,
            dependencies,
        })
    }))
}

/// The fetcher's ref attribute classified against the derivation's
/// `version`, with the variables of `scope`.
fn classify_ref(ref_attr: &RefAttr, scope: &Scope, version: Option<&str>) -> SourceRef {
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
        }) if scope.version_vars.contains_key(name) => SourceRef::FromVersion(VersionRef::Ident),
        RefValue::Str(StrValue {
            value,
            origin: StrOrigin::Written(range),
        }) => written_ref(key, value, *range, version),
        RefValue::Str(StrValue { value, .. }) => SourceRef::Fixed(value.clone()),
        // A string that interpolates no version (`"${pname}-stable"`) does
        // not move with it.
        RefValue::Template(node) => scope
            .version_vars
            .keys()
            .find(|var| node.interpolated_var_affixes(var, &scope.vars).is_some())
            .map_or_else(
                || fixed_template(node, scope),
                |version_var| {
                    SourceRef::FromVersion(VersionRef::Template(VersionTemplate {
                        node: node.clone(),
                        version_var: version_var.clone(),
                        vars: scope.vars.clone(),
                    }))
                },
            ),
    }
}

/// A string template that names no version: the ref it spells out with the
/// variables of `scope`, or `Missing` when it needs any other expression.
fn fixed_template(node: &NixNode, scope: &Scope) -> SourceRef {
    node.interpolated_string_content(&scope.vars)
        .map_or(SourceRef::Missing, SourceRef::Fixed)
}

/// A ref written out as `value`, classified against the derivation's
/// `version`.
fn written_ref(key: RefKey, value: &str, range: TextRange, version: Option<&str>) -> SourceRef {
    let kind = if value.is_empty() {
        WrittenKind::Empty
    } else if is_commit_hash(value) {
        WrittenKind::Commit
    } else if Some(value) == version {
        WrittenKind::Version
    } else {
        WrittenKind::Other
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
