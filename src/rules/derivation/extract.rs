//! AST extraction: turning `rec { version = "..."; src = fetchX { ... }; }`
//! (or a lambda-wrapped equivalent) into a `DerivationCall`.

use std::collections::HashMap;

use crate::parser::{AttrPath, NixNode, Scope, StrOrigin, StrValue, TextRange};
use crate::rules::derivation::{DerivationVersion, MovingSrc, src_description};
use crate::rules::fetcher::kind::FetcherKind;
use crate::rules::fetcher::{
    GitCall, RefAttr, RefKey, RefValue, WrittenRef, is_commit_hash, read_git_call,
};
use crate::rules::follow::{RefPolicy, VersionPolicy};
use crate::rules::traits::Problem;

/// A derivation call this rule reads: `version`, and the git fetcher call
/// of its `src`.
pub(super) struct DerivationCall {
    /// The function as the rule names it, e.g. `mkDerivation`.
    pub(super) function: &'static str,
    pub(super) version: DerivationVersion,
    pub(super) source_ref: SourceRef,
    /// The git fetcher call at `src`.
    pub(super) src: GitCall,
    pub(super) policy: VersionPolicy,
}

/// The fetcher's ref attribute and how it relates to the
/// derivation's `version`.
pub(super) enum SourceRef {
    Missing,
    /// A ref this rule does not move: a branch, a version other than
    /// `version`, or a value resolved from other attributes.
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

/// The derivation call `node` is when it calls one of `functions` with a
/// version-shaped `version` and a git fetcher `src`, or `None` when it is no
/// call this rule reads (any other `version`, a source that needs
/// evaluation to read). A source that cannot be read is a problem, and so
/// is a `# follow:` on it: the version moves to the newest tag.
pub(super) fn try_extract_call(
    functions: &[&'static str],
    node: &NixNode,
) -> Option<Result<DerivationCall, Problem>> {
    let MovingSrc {
        function,
        attr_set: arg,
        lambda_param,
        version,
        src: src_value,
    } = MovingSrc::of(node, functions)?;
    let FetcherKind::Git(fetcher) =
        FetcherKind::from_name(&src_value.apply_function_short_name()?)?
    else {
        return None;
    };
    let src_arg = src_value.apply_argument()?;
    let policy = match RefPolicy::read_without_follow(
        &[&arg, node, &src_arg, &src_value],
        &src_description(fetcher.name(), function),
    ) {
        Ok(policy) => policy,
        Err(problem) => return Some(Err(problem)),
    };

    let scope = scope(&arg, lambda_param.as_deref(), &version.value);
    let src = match read_git_call(fetcher, &src_arg, &scope) {
        Ok(Some(src)) => src,
        Ok(None) => return None,
        Err(problem) => return Some(Err(problem)),
    };
    let source_ref = src
        .source
        .ref_attr
        .as_ref()
        .map_or(SourceRef::Missing, |ref_attr| {
            classify_ref(ref_attr, &scope, &version.value)
        });
    Some(Ok(DerivationCall {
        function,
        version,
        source_ref,
        src,
        policy,
    }))
}

/// The variables the `src` of the derivation argument `arg` may name: the
/// other plain string attributes of `arg` and its `version`, under each
/// name they are reachable by: bare when `arg` is `rec`, and
/// `{lambda_param}.` when it is returned by a lambda.
fn scope(arg: &NixNode, lambda_param: Option<&str>, version: &str) -> Scope {
    let mut prefixes = Vec::new();
    if arg.is_rec_attr_set() {
        prefixes.push(String::new());
    }
    if let Some(param) = lambda_param {
        prefixes.push(format!("{param}."));
    }
    let attrs: Vec<(String, String)> = arg
        .children()
        .into_iter()
        .filter(|child| child.kind() == rnix::SyntaxKind::NODE_ATTRPATH_VALUE)
        .filter_map(|child| {
            let Some(AttrPath::Static(segments)) = child.attr_path() else {
                return None;
            };
            let [key] = segments.as_slice() else {
                return None;
            };
            let value = child.attr_value()?.pure_string_content()?;
            (key != "version").then(|| (key.clone(), value))
        })
        .collect();
    Scope {
        vars: prefixes
            .iter()
            .flat_map(|prefix| {
                attrs
                    .iter()
                    .map(move |(key, value)| (format!("{prefix}{key}"), value.clone()))
            })
            .collect(),
        version_vars: prefixes
            .iter()
            .map(|prefix| (format!("{prefix}version"), version.to_string()))
            .collect(),
    }
}

/// The fetcher's ref attribute classified against the derivation's
/// `version`, with the variables of `scope`.
fn classify_ref(ref_attr: &RefAttr, scope: &Scope, version: &str) -> SourceRef {
    let key = ref_attr.key;
    if key == RefKey::Ref {
        // `builtins.fetchGit`'s `ref` names a branch and never moves (see
        // `fetcher::git::moving_ref`).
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
fn written_ref(key: RefKey, value: &str, range: TextRange, version: &str) -> SourceRef {
    let kind = if value.is_empty() {
        WrittenKind::Empty
    } else if is_commit_hash(value) {
        WrittenKind::Commit
    } else if value == version {
        WrittenKind::Version
    } else {
        return SourceRef::Fixed(value.to_string());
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
