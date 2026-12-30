mod core;
mod dependencies;
mod extract;
mod resolve;

pub use core::DerivationRule;
pub(crate) use dependencies::Dependencies;

use crate::parser::{ArgumentSet, AttrPath, NixNode, Scope, TextRange};
use crate::rules::traits::Update;
use crate::utils::VersionDetector;

/// A call of one of the enabled derivation `functions` whose `src` moves
/// with its version: the one test both the derivation rules and the
/// fetcher rule (for the fetcher call at `src`) decide by.
pub(crate) struct MovingSrc {
    /// The function's short name, e.g. `mkDerivation`.
    pub(crate) function: &'static str,
    pub(crate) attr_set: NixNode,
    /// The parameter of the lambda whose body `attr_set` is, if any.
    pub(crate) lambda_param: Option<String>,
    pub(crate) version: DerivationVersion,
    /// The fetcher call at `src` (see [`src_call`]).
    pub(crate) src: NixNode,
}

impl MovingSrc {
    /// The derivation call `call` when it calls one of `functions` with a
    /// version-shaped `version` and a fetcher call at `src`.
    pub(crate) fn of(call: &NixNode, functions: &[&'static str]) -> Option<Self> {
        let name = call.apply_function_short_name()?;
        let function = *functions.iter().find(|&&function| function == name)?;
        let ArgumentSet {
            attr_set,
            lambda_param,
        } = call.apply_argument_set()?;
        let version = DerivationVersion::read(&attr_set)?;
        let src = src_call(&attr_set)?;
        Some(Self {
            function,
            attr_set,
            lambda_param,
            version,
            src,
        })
    }

    /// The variables the attributes of the call may name: its other plain
    /// string attributes and its `version`, under each name they are
    /// reachable by ([`Self::attr_prefixes`]).
    pub(crate) fn scope(&self) -> Scope {
        let attrs: Vec<(String, String)> = self
            .attr_set
            .children()
            .into_iter()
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
        let mut scope = Scope::default();
        for prefix in self.attr_prefixes() {
            let named = |(key, value): &(String, String)| (format!("{prefix}{key}"), value.clone());
            scope.vars.extend(attrs.iter().map(named));
            let version = self.version.value.clone();
            scope
                .version_vars
                .insert(format!("{prefix}version"), version);
        }
        scope
    }

    /// What an attribute of the call is named after inside it: nothing when
    /// the set is `rec`, and `{lambda_param}.` when a lambda returns it.
    fn attr_prefixes(&self) -> Vec<String> {
        let bare = self.attr_set.is_rec_attr_set().then(String::new);
        let param = self.lambda_param.as_ref().map(|param| format!("{param}."));
        bare.into_iter().chain(param).collect()
    }

    /// The dependencies of the call, or `None` when its function has no
    /// dependency hash this tool computes.
    pub(crate) fn dependencies(&self) -> Option<Dependencies> {
        let mut scope = self.scope();
        // `sourceRoot` starts with the name the source is unpacked as, which
        // is read and left out (`dependencies::source_root`), so any will do.
        for prefix in self.attr_prefixes() {
            scope
                .vars
                .insert(format!("{prefix}src.name"), "source".to_string());
        }
        Dependencies::read(self.function, &self.attr_set, &scope)
    }
}

/// A derivation's `version`, written as a plain string shaped like a
/// version. A derivation rule moves only a derivation that has one.
pub(crate) struct DerivationVersion {
    pub(crate) value: String,
    range: TextRange,
}

impl DerivationVersion {
    /// The `version` of the derivation argument `attr_set`, when it is a
    /// plain string shaped like a version.
    pub(crate) fn read(attr_set: &NixNode) -> Option<Self> {
        let node = attr_set.find_attr_by_key("version")?.attr_value()?;
        let value = node.pure_string_content()?;
        VersionDetector::is_version(&value).then(|| Self {
            value,
            range: node.text_range(),
        })
    }

    /// The version once the source's ref moves from `current` to `new`,
    /// when this version names `current`: the ref itself, or the ref after
    /// its prefix (`1.2` names `v1.2`, and moves to `1.3` for `v1.3`), which
    /// may have `_` for `.` (`8.5.0` names `curl-8_5_0`).
    /// `None` when it names some other ref.
    pub(crate) fn after_move(&self, current: &str, new: &str) -> Option<String> {
        if self.value == current {
            return Some(new.to_string());
        }
        let (prefix, version) = VersionDetector::split_prefix(current);
        if prefix.is_empty() {
            return None;
        }
        let new = new.strip_prefix(prefix)?;
        if version == self.value {
            Some(new.to_string())
        } else {
            (version.replace('_', ".") == self.value).then(|| new.replace('_', "."))
        }
    }

    /// The edit writing `new` as the version of `function`.
    pub(crate) fn edit(&self, function: &str, new: &str) -> Update {
        Update::string_literal(function, "version", new, self.range)
    }
}

/// The fetcher call at the `src` of the derivation argument `attr_set`.
/// Both the derivation rules and the fetcher rule find a derivation's
/// source this way.
pub(crate) fn src_call(attr_set: &NixNode) -> Option<NixNode> {
    let value = attr_set.find_attr_by_key("src")?.attr_value()?;
    (value.kind() == rnix::SyntaxKind::NODE_APPLY).then_some(value)
}

/// How a `Problem::FollowUnsupported` names the `fetcher` call at the `src`
/// of a `function` call.
pub(crate) fn src_description(fetcher: &str, function: &str) -> String {
    format!("the {fetcher} src of {function}, whose version moves to the newest tag")
}

/// How a `Problem::FollowUnsupported` names the `fetcher` call at the `src`
/// of a `function` call no enabled rule moves.
pub(crate) fn pinned_src_description(fetcher: &str, function: &str) -> String {
    format!("the {fetcher} src of {function}, which no enabled rule moves")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(value: &str) -> DerivationVersion {
        DerivationVersion {
            value: value.to_string(),
            range: TextRange { start: 0, end: 0 },
        }
    }

    #[test]
    fn a_version_moves_with_the_ref_it_names() {
        assert_eq!(
            version("1.0").after_move("1.0", "1.1").as_deref(),
            Some("1.1")
        );
        assert_eq!(
            version("1.0").after_move("v1.0", "v1.1").as_deref(),
            Some("1.1")
        );
        assert_eq!(version("1.0").after_move("v2.0", "v2.1"), None);
        assert_eq!(version("unstable").after_move("v1.0", "v1.1"), None);
    }
}
