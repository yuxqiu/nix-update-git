mod core;
mod dependencies;
mod extract;
mod resolve;

pub use core::DerivationRule;
pub(crate) use dependencies::Dependencies;

use crate::parser::{ArgumentSet, AttrPath, NixNode, Scope, TextRange};
use crate::rules::fetcher::call_nodes;
use crate::rules::follow::{RefPolicy, VersionPolicy};
use crate::rules::traits::{Problem, Update};
use crate::utils::VersionDetector;

/// A call of one of the enabled derivation `functions` with a fetcher call
/// at `src`: the one test both the derivation rules and the fetcher rule (for
/// the fetcher call at `src`) decide by.
pub(crate) struct MovingSrc {
    call: NixNode,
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
            call: call.clone(),
            function,
            attr_set,
            lambda_param,
            version,
            src,
        })
    }

    /// What the comments on the derivation call, its `version`, or the fetcher
    /// call at its `src` allow the source to do. One on another attribute of
    /// the derivation says nothing about the source. Without a `# follow:`,
    /// the source moves with a version, so one without a version stays.
    pub(crate) fn policy(&self) -> Result<RefPolicy, Problem> {
        let version = self.attr_set.find_attr_by_key("version");
        let src = call_nodes(&self.src);
        let nodes: Vec<&NixNode> = [&self.attr_set, &self.call]
            .into_iter()
            .chain(&version)
            .chain(&src)
            .collect();
        let policy = RefPolicy::read(&nodes)?;
        Ok(match policy {
            RefPolicy::Version(_) if !self.has_version() => {
                RefPolicy::Version(VersionPolicy::Pinned)
            }
            policy => policy,
        })
    }

    fn has_version(&self) -> bool {
        self.version
            .as_ref()
            .is_some_and(DerivationVersion::is_version)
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
    /// dependency hash this tool computes, or nothing under `policy` moves
    /// it: neither a version nor a `# follow:`.
    pub(crate) fn dependencies(&self, policy: &RefPolicy) -> Option<Dependencies> {
        if !self.has_version() && !matches!(policy, RefPolicy::Follow(_)) {
            return None;
        }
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

    /// The version once the source moves to `tag` from the tag `current`, or
    /// from a commit, a branch or no ref at all (`None`). The result is
    /// `None` when the version stays:
    ///
    /// - One that names `current` becomes the same spelling of `tag`: `1.2`
    ///   for `v1.2` moves to `1.3` for `v1.3`.
    /// - From no tag, it is written as it was: `1.0` moves to `1.1` for `v1.1`,
    ///   and `v1.0` to `v1.1`.
    /// - One that names another ref than `current` stays: only the user knows
    ///   how the two belong together.
    /// - A `version` that is none (`unstable`) stays, and so does any for a tag
    ///   without a number (`nightly`), unless it is the tag itself.
    /// - Any other would no longer name the source, so it is [`NoVersionInTag`].
    pub(crate) fn at_tag(
        &self,
        current: Option<&str>,
        tag: &str,
    ) -> Result<Option<String>, NoVersionInTag> {
        let changed = |new: &str| Ok((new != self.value).then(|| new.to_string()));
        if current == Some(tag) {
            return Ok(None);
        }
        if current == Some(self.value.as_str()) {
            return changed(tag);
        }
        let like_this = |new: &&String| VersionDetector::same_shape(&self.value, new);
        let spellings = VersionDetector::spellings(tag);
        let [_, version, dotted] = &spellings;
        let new =
            if let Some(current) = current {
                let named = std::iter::zip(VersionDetector::spellings(current), &spellings)
                    .find_map(|(current, new)| (current == self.value).then_some(new));
                let Some(new) = named else {
                    return Ok(None);
                };
                Some(new).filter(|new| VersionDetector::is_version(new) || like_this(new))
            } else {
                spellings.iter().find(like_this).or_else(|| {
                    let underscored = self.value.contains('_');
                    (self.is_version() && VersionDetector::is_version(tag))
                        .then_some(if underscored { version } else { dotted })
                })
            };
        let has_number = |s: &str| s.contains(|c: char| c.is_ascii_digit());
        match new {
            Some(new) => changed(new),
            None if !has_number(&self.value) || !has_number(tag) => Ok(None),
            None => Err(NoVersionInTag),
        }
    }

    /// The edit writing `new` as the version of `function`.
    pub(crate) fn edit(&self, function: &str, new: &str) -> Update {
        Update::string_literal(function, "version", new, self.range)
    }
}

/// A tag gives no version to write in place of the one that named the source.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NoVersionInTag;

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
            version("1.0").at_tag(Some("1.0"), "1.1"),
            Ok(Some("1.1".to_string()))
        );
        assert_eq!(
            version("1.0").at_tag(Some("v1.0"), "v1.1"),
            Ok(Some("1.1".to_string()))
        );
        for (current, new) in [("r-8_5_0", "r-8_6_0"), ("8_5_0", "8_6_0")] {
            assert_eq!(
                version("8.5.0").at_tag(Some(current), new),
                Ok(Some("8.6.0".to_string()))
            );
        }
        assert_eq!(
            version("2.17.0").at_tag(Some("log4j-2.17.0"), "log4j-2.18.0"),
            Ok(Some("2.18.0".to_string()))
        );
        assert_eq!(
            version("2024a").at_tag(Some("v2024a"), "v2025b"),
            Ok(Some("2025b".to_string()))
        );
        assert_eq!(version("1.0").at_tag(Some("v1.0"), "nightly"), Ok(None));
        assert_eq!(version("unstable").at_tag(Some("v1.0"), "v1.1"), Ok(None));
    }

    #[test]
    fn a_version_beside_a_ref_that_is_none_is_written_as_it_was() {
        for (written, tag, new) in [
            ("1.0", "v1.1", Some("1.1")),
            ("v1.0", "v1.1", Some("v1.1")),
            ("8.5.0", "curl-8_6_0", Some("8.6.0")),
            ("8_5_0", "curl-8_6_0", Some("8_6_0")),
            ("0-unstable-2025-01-31", "v1.1", Some("1.1")),
            ("1.1", "v1.1", None),
            ("2.17.0", "log4j-2.18.0", Some("2.18.0")),
            ("2024a", "2025b", Some("2025b")),
            ("2024a", "v2025b", Some("2025b")),
            ("1.0", "nightly", None),
            ("unstable", "v1.1", None),
        ] {
            assert_eq!(
                version(written).at_tag(None, tag),
                Ok(new.map(str::to_string)),
                "{written} for {tag}"
            );
        }
        assert_eq!(version("1.0").at_tag(Some("v2.0"), "v2.1"), Ok(None));
        assert_eq!(
            version("1.28.3").at_tag(None, "k8s1.29.0"),
            Err(NoVersionInTag)
        );
        assert_eq!(
            version("1.0").at_tag(Some("v1.0"), "k8s1.29.0"),
            Err(NoVersionInTag)
        );
        assert_eq!(version("9.0").at_tag(Some("v2.1"), "v2.1"), Ok(None));
    }
}
