mod core;
mod dependencies;
mod extract;
mod resolve;

pub use core::DerivationRule;
pub(crate) use dependencies::Dependencies;

use crate::parser::{ArgumentSet, AttrPath, NixNode, Scope, TextRange};
use crate::rules::fetcher::is_commit_hash;
use crate::rules::follow::{RefPolicy, VersionPolicy};
use crate::rules::traits::{Problem, Update};
use crate::utils::VersionDetector;

/// A call of one of the enabled derivation `functions` with a fetcher call
/// at `src`: the one test both the derivation rules and the fetcher rule (for
/// the fetcher call at `src`) decide by.
pub(crate) struct MovingSrc {
    /// The function's short name, e.g. `mkDerivation`.
    pub(crate) function: &'static str,
    pub(crate) attr_set: NixNode,
    /// The parameter of the lambda whose body `attr_set` is, if any.
    pub(crate) lambda_param: Option<String>,
    pub(crate) version: Option<DerivationVersion>,
    /// The fetcher call at `src` (see [`src_call`]).
    pub(crate) src: NixNode,
}

impl MovingSrc {
    /// The derivation call `call` when it calls one of `functions` with a
    /// fetcher call at `src`.
    pub(crate) fn of(call: &NixNode, functions: &[&'static str]) -> Option<Self> {
        let name = call.apply_function_short_name()?;
        let function = *functions.iter().find(|&&function| function == name)?;
        let ArgumentSet {
            attr_set,
            lambda_param,
        } = call.apply_argument_set()?;
        let version = DerivationVersion::read(&attr_set);
        let src = src_call(&attr_set)?;
        Some(Self {
            function,
            attr_set,
            lambda_param,
            version,
            src,
        })
    }

    /// What the comments on the derivation call `call`, or on the fetcher call
    /// at its `src`, allow the source to do. Without a `# follow:`, the source
    /// moves with a version, so one without a version stays.
    pub(crate) fn policy(&self, call: &NixNode) -> Result<RefPolicy, Problem> {
        let src_arg = self.src.apply_argument();
        let nodes: Vec<&NixNode> = [&self.attr_set, call, &self.src]
            .into_iter()
            .chain(&src_arg)
            .collect();
        let policy = RefPolicy::read(&nodes)?;
        let has_version = self
            .version
            .as_ref()
            .is_some_and(DerivationVersion::is_version);
        Ok(match policy {
            RefPolicy::Version(_) if !has_version => RefPolicy::Version(VersionPolicy::Pinned),
            policy => policy,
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
            if let Some(version) = &self.version {
                scope
                    .version_vars
                    .insert(format!("{prefix}version"), version.value.clone());
            }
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

/// A derivation's `version`, written as a plain string.
pub(crate) struct DerivationVersion {
    pub(crate) value: String,
    range: TextRange,
}

impl DerivationVersion {
    /// The `version` of the derivation argument `attr_set`, when it is a
    /// plain string.
    pub(crate) fn read(attr_set: &NixNode) -> Option<Self> {
        let node = attr_set.find_attr_by_key("version")?.attr_value()?;
        let value = node.pure_string_content()?;
        Some(Self {
            value,
            range: node.text_range(),
        })
    }

    /// Whether it is shaped like a version (`1.0`, but not `unstable`).
    pub(crate) fn is_version(&self) -> bool {
        VersionDetector::is_version(&self.value)
    }

    /// The version once the source moves from the ref `current` to `tag`, or
    /// `None` when it stays. One that names `current` moves with it
    /// ([`Self::after_move`]). Where `current` is no version (a commit, a
    /// branch), a version is written as it was: `1.0` moves to `1.1` for
    /// `v1.1`, and `v1.0` to `v1.1`. A version beside another version ref is
    /// [`NamesOtherRef`]; a `version` that is none names nothing and stays.
    pub(crate) fn at_tag(&self, current: &str, tag: &str) -> Result<Option<String>, NamesOtherRef> {
        if current == tag {
            return Ok(None);
        }
        if let Some(new) = self.after_move(current, tag) {
            return Ok(Some(new));
        }
        if !self.is_version() {
            return Ok(None);
        }
        if !is_commit_hash(current) && VersionDetector::is_version(current) {
            return Err(NamesOtherRef);
        }
        let [name, version, dotted] = VersionDetector::spellings(tag);
        let prefix = |s| VersionDetector::split_prefix(s).0;
        let new = if prefix(&self.value) == prefix(tag) {
            name
        } else if self.value.contains('_') {
            version
        } else {
            dotted
        };
        Ok((new != self.value).then_some(new))
    }

    /// The version once the source's ref moves from `current` to `new`, when
    /// this version is one of the `VersionDetector::spellings` of `current`
    /// (`1.2` names `v1.2`, and moves to `1.3` for `v1.3`). `None` when it
    /// names some other ref.
    fn after_move(&self, current: &str, new: &str) -> Option<String> {
        std::iter::zip(
            VersionDetector::spellings(current),
            VersionDetector::spellings(new),
        )
        .find_map(|(current, new)| (current == self.value).then_some(new))
    }

    /// The edit writing `new` as the version of `function`.
    pub(crate) fn edit(&self, function: &str, new: &str) -> Update {
        Update::string_literal(function, "version", new, self.range)
    }
}

/// A version names another ref than its source's.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NamesOtherRef;

/// The fetcher call at the `src` of the derivation argument `attr_set`.
/// Both the derivation rules and the fetcher rule find a derivation's
/// source this way.
pub(crate) fn src_call(attr_set: &NixNode) -> Option<NixNode> {
    let value = attr_set.find_attr_by_key("src")?.attr_value()?;
    (value.kind() == rnix::SyntaxKind::NODE_APPLY).then_some(value)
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
        for (current, new) in [("r-8_5_0", "r-8_6_0"), ("8_5_0", "8_6_0")] {
            assert_eq!(
                version("8.5.0").after_move(current, new).as_deref(),
                Some("8.6.0")
            );
        }
        assert_eq!(version("1.0").after_move("v2.0", "v2.1"), None);
        assert_eq!(version("unstable").after_move("v1.0", "v1.1"), None);
    }

    #[test]
    fn a_version_beside_a_ref_that_is_none_is_written_as_it_was() {
        let sha = "1111111111111111111111111111111111111111";
        for (written, tag, new) in [
            ("1.0", "v1.1", Some("1.1")),
            ("v1.0", "v1.1", Some("v1.1")),
            ("8.5.0", "curl-8_6_0", Some("8.6.0")),
            ("8_5_0", "curl-8_6_0", Some("8_6_0")),
            ("0-unstable-2025-01-31", "v1.1", Some("1.1")),
            ("1.1", "v1.1", None),
            ("unstable", "v1.1", None),
        ] {
            for current in [sha, "main", ""] {
                assert_eq!(
                    version(written).at_tag(current, tag),
                    Ok(new.map(str::to_string)),
                    "{written} at {current}"
                );
            }
        }
        assert_eq!(version("1.0").at_tag("v2.0", "v2.1"), Err(NamesOtherRef));
        assert_eq!(version("9.0").at_tag("v2.1", "v2.1"), Ok(None));
    }
}
