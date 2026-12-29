//! Reading a fetcher call's attributes.

use crate::forge::{Repo, WebUrl, strip_url_scheme};
use crate::parser::{Attr, AttrError, NixNode, ParsedAttrs, Scope, StrValue};
use crate::rules::traits::Problem;

use super::kind::{FetcherKind, GitFetcher, UrlFetcher};
use super::{RefKey, ref_keys};

/// The attributes of the fetcher call argument `attr_set`, with the
/// variables `scope` gives resolved: the version variables only in a ref
/// attribute, where a string interpolating variables is kept as written.
/// `null` reads as unset where the fetcher takes it as its default.
fn parse_fetcher_attrset(kind: FetcherKind, attr_set: &NixNode, scope: &Scope) -> ParsedAttrs {
    let version_keys: Vec<&str> = match kind {
        FetcherKind::Git(fetcher) => ref_keys(fetcher).iter().map(|key| key.attr()).collect(),
        FetcherKind::Url(_) => Vec::new(),
    };
    attr_set.parse_attrs(scope, &version_keys, kind.nullable_keys())
}

/// A git fetcher call this tool reads: what it fetches, and its attributes.
pub struct GitCall {
    pub source: GitSource,
    pub parsed: ParsedAttrs,
}

/// A URL fetcher call this tool reads: what it fetches, and its attributes.
pub struct UrlCall {
    pub source: UrlSource,
    pub parsed: ParsedAttrs,
}

/// A git fetcher call's repository and ref attribute.
pub struct GitSource {
    pub fetcher: GitFetcher,
    pub repo: Repo,
    /// The first of `ref_keys` the call sets, `None` when it sets none.
    pub ref_attr: Option<RefAttr>,
}

/// A URL fetcher call's URL.
pub struct UrlSource {
    pub fetcher: UrlFetcher,
    pub url: String,
}

/// A git fetcher call's ref attribute.
pub struct RefAttr {
    pub key: RefKey,
    pub value: RefValue,
}

/// The value of a ref attribute.
pub enum RefValue {
    Str(StrValue),
    /// A string interpolating the version (`Attr::Template`).
    Template(NixNode),
}

/// The call of `fetcher` with argument `attr_set`, read with the variables
/// `scope` gives (see [`parse_fetcher_attrset`]), its repository and ref
/// read once: `Ok(None)` when the call is not one this tool reads (see
/// [`read_or_skip`]), or fetches no git repository (`Forge::fetches_git`).
///
/// # Errors
///
/// `Problem::SourceUnreadable` when a location attribute is unset or of
/// another type, or the ref attribute is not a string.
pub fn read_git_call(
    fetcher: GitFetcher,
    attr_set: &NixNode,
    scope: &Scope,
) -> Result<Option<GitCall>, Problem> {
    git_call(
        fetcher,
        parse_fetcher_attrset(FetcherKind::Git(fetcher), attr_set, scope),
    )
}

/// [`read_git_call`] on attributes already parsed for `fetcher`.
fn git_call(fetcher: GitFetcher, parsed: ParsedAttrs) -> Result<Option<GitCall>, Problem> {
    let source = read_or_skip(FetcherKind::Git(fetcher), &parsed, || {
        git_source(fetcher, &parsed)
    })?;
    Ok(source.map(|source| GitCall { source, parsed }))
}

/// The call of `fetcher` with argument `attr_set`, its URL read once:
/// `Ok(None)` when the call is not one this tool reads (see
/// [`read_or_skip`]).
///
/// # Errors
///
/// `Problem::SourceUnreadable` when no URL is set or one is of another
/// type.
pub fn read_url_call(fetcher: UrlFetcher, attr_set: &NixNode) -> Result<Option<UrlCall>, Problem> {
    url_call(
        fetcher,
        parse_fetcher_attrset(FetcherKind::Url(fetcher), attr_set, &Scope::default()),
    )
}

/// [`read_url_call`] on attributes already parsed for `fetcher`.
fn url_call(fetcher: UrlFetcher, parsed: ParsedAttrs) -> Result<Option<UrlCall>, Problem> {
    let source = read_or_skip(FetcherKind::Url(fetcher), &parsed, || {
        UrlFetcher::url(&parsed).map(|url| Some(UrlSource { fetcher, url }))
    })?;
    Ok(source.map(|source| UrlCall { source, parsed }))
}

/// What `read` reads from a call of `kind`, or `None` when that cannot be
/// told without evaluating Nix: a key is computed, so any attribute may be
/// set, or a location or ref attribute is an expression. Any other
/// attribute that cannot be read is a problem where the hash depends on it.
fn read_or_skip<T>(
    kind: FetcherKind,
    parsed: &ParsedAttrs,
    read: impl FnOnce() -> Result<Option<T>, AttrError>,
) -> Result<Option<T>, Problem> {
    if parsed.has_computed_key() {
        return Ok(None);
    }
    match read() {
        Ok(source) => Ok(source),
        Err(AttrError::NotLiteral(_)) => Ok(None),
        Err(reason) => Err(Problem::SourceUnreadable {
            fetcher: kind.name(),
            reason,
        }),
    }
}

/// The git repository and ref of a call of `fetcher`; `None` when the call
/// fetches no git repository.
fn git_source(fetcher: GitFetcher, parsed: &ParsedAttrs) -> Result<Option<GitSource>, AttrError> {
    if let GitFetcher::Forge(forge) = fetcher
        && !forge.fetches_git(parsed)?
    {
        return Ok(None);
    }
    Ok(Some(GitSource {
        fetcher,
        repo: fetcher.repo(parsed)?,
        ref_attr: ref_attr(fetcher, parsed)?,
    }))
}

/// The call's ref attribute: the first of `ref_keys` it sets.
fn ref_attr(fetcher: GitFetcher, parsed: &ParsedAttrs) -> Result<Option<RefAttr>, AttrError> {
    let Some((key, attr)) = ref_keys(fetcher)
        .iter()
        .find_map(|&key| parsed.get(key.attr()).map(|attr| (key, attr)))
    else {
        return Ok(None);
    };
    let name = key.attr().to_string();
    let value = match attr {
        Attr::Str(value) => RefValue::Str(value.clone()),
        Attr::Template(node) => RefValue::Template(node.clone()),
        Attr::Expression => return Err(AttrError::NotLiteral(name)),
        Attr::Null => return Err(AttrError::Null(name)),
        Attr::Bool(_) | Attr::Int(_) | Attr::List(_) => {
            return Err(AttrError::NotA {
                key: name,
                expected: "string",
            });
        }
    };
    Ok(Some(RefAttr { key, value }))
}

impl UrlSource {
    /// The URL the diff shows the call's edits under: in the
    /// "domain/project" form for recognized hosts, else itself without the
    /// scheme.
    #[must_use]
    pub fn display_target(&self) -> String {
        WebUrl::parse(&self.url).map_or_else(
            || strip_url_scheme(&self.url).to_string(),
            |web| web.display_target(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::RefKey;
    use super::super::kind::FetcherKind;
    use super::{git_call, parse_fetcher_attrset, url_call};
    use crate::parser::{Attr, AttrError, NixFile, ParsedAttrs, Scope, StrOrigin, StrValue};
    use crate::rules::traits::Problem;

    /// The attributes of the first attribute set in `content`, read for a
    /// call of `kind` with `scope`.
    fn parse_as(kind: FetcherKind, content: &str, scope: &Scope) -> ParsedAttrs {
        let root = NixFile::parse(content).unwrap().root_node();
        let attr_set = root
            .traverse()
            .find(|n| n.kind() == rnix::SyntaxKind::NODE_ATTR_SET)
            .unwrap();
        parse_fetcher_attrset(kind, &attr_set, scope)
    }

    /// Whether a call of `kind` with `parsed` is read (`Ok(true)`) or left
    /// out (`Ok(false)`).
    fn read_call(kind: FetcherKind, parsed: ParsedAttrs) -> Result<bool, Problem> {
        match kind {
            FetcherKind::Git(fetcher) => git_call(fetcher, parsed).map(|c| c.is_some()),
            FetcherKind::Url(fetcher) => url_call(fetcher, parsed).map(|c| c.is_some()),
        }
    }

    /// Whether a GitHub call with `parsed` is left out.
    fn needs_evaluation(parsed: ParsedAttrs) -> bool {
        matches!(read_call(github(), parsed), Ok(false))
    }

    /// Whether a GitHub call with `parsed` is read.
    fn reads(parsed: ParsedAttrs) -> bool {
        matches!(read_call(github(), parsed), Ok(true))
    }

    /// Whether a call of `fetcher` with `attrs` is read.
    fn read(fetcher: &str, attrs: &str) -> Result<bool, Problem> {
        let kind = FetcherKind::from_name(fetcher).unwrap();
        read_call(kind, parse_as(kind, attrs, &Scope::default()))
    }

    /// Why a call of `fetcher` with `attrs` cannot be read.
    fn unreadable(fetcher: &str, attrs: &str) -> Option<AttrError> {
        match read(fetcher, attrs) {
            Err(Problem::SourceUnreadable { reason, .. }) => Some(reason),
            _ => None,
        }
    }

    #[test]
    fn a_call_that_fetches_no_git_repository_is_not_read() {
        let hg = r#"{ owner = "o"; repo = "r"; vc = "hg"; rev = "1"; }"#;
        assert!(matches!(read("fetchFromSourcehut", hg), Ok(false)));
        let git = r#"{ owner = "o"; repo = "r"; vc = "git"; rev = "1"; }"#;
        assert!(matches!(read("fetchFromSourcehut", git), Ok(true)));
    }

    #[test]
    fn a_location_or_ref_that_is_null_or_of_another_type_is_a_problem() {
        assert_eq!(
            unreadable("fetchFromGitHub", r#"{ owner = null; repo = "r"; }"#),
            Some(AttrError::Null("owner".to_string()))
        );
        assert_eq!(
            unreadable("fetchpatch", "{ url = null; }"),
            Some(AttrError::Null("url".to_string()))
        );
        assert_eq!(
            unreadable("fetchFromRepoOrCz", r#"{ repo = "r"; rev = null; }"#),
            Some(AttrError::Null("rev".to_string()))
        );
        assert_eq!(
            unreadable("fetchgit", r#"{ url = "https://e.org/r"; rev = 5; }"#),
            Some(AttrError::NotA {
                key: "rev".to_string(),
                expected: "string"
            })
        );
        assert_eq!(
            unreadable("fetchGit", r#"{ url = "https://e.org/r"; ref = true; }"#),
            Some(AttrError::NotA {
                key: "ref".to_string(),
                expected: "string"
            })
        );
        assert_eq!(
            unreadable("fetchpatch", "{ urls = [ ]; }"),
            Some(AttrError::Unset("url".to_string()))
        );
        // `null` where the fetcher takes it as the default reads as unset.
        assert_eq!(
            unreadable(
                "fetchFromGitHub",
                r#"{ owner = "o"; repo = "r"; tag = null; rev = "v1"; }"#
            ),
            None
        );
    }

    #[test]
    fn the_ref_is_tag_then_rev_then_ref_of_builtins_fetch_git() {
        let ref_key = |fetcher: &str, attrs: &str| {
            let FetcherKind::Git(git) = FetcherKind::from_name(fetcher).unwrap() else {
                panic!("{fetcher} is not a git fetcher");
            };
            let parsed = parse_as(FetcherKind::Git(git), attrs, &Scope::default());
            let call = git_call(git, parsed).unwrap().unwrap();
            call.source.ref_attr.map(|ref_attr| ref_attr.key)
        };
        let url = r#"url = "https://e.org/r";"#;
        assert_eq!(
            ref_key(
                "fetchgit",
                &format!(r#"{{ {url} rev = "r"; tag = "t"; ref = "f"; }}"#)
            ),
            Some(RefKey::Tag)
        );
        assert_eq!(
            ref_key("fetchgit", &format!(r#"{{ {url} rev = "r"; ref = "f"; }}"#)),
            Some(RefKey::Rev)
        );
        assert_eq!(
            ref_key("fetchgit", &format!(r#"{{ {url} ref = "f"; }}"#)),
            None
        );
        assert_eq!(
            ref_key("fetchGit", &format!(r#"{{ {url} ref = "f"; }}"#)),
            Some(RefKey::Ref)
        );
    }

    #[test]
    fn a_url_list_with_an_expression_needs_evaluation() {
        assert!(matches!(read("fetchpatch", "{ urls = [ x ]; }"), Ok(false)));
    }

    fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    fn github() -> FetcherKind {
        FetcherKind::from_name("fetchFromGitHub").unwrap()
    }

    fn parse(content: &str, scope: &Scope) -> ParsedAttrs {
        parse_as(github(), content, scope)
    }

    fn rec_scope() -> Scope {
        Scope {
            vars: vars(&[("pname", "foo")]),
            version_vars: vars(&[("version", "1.0")]),
        }
    }

    #[test]
    fn plain_attributes_are_read() {
        let parsed = parse(
            r#"{ owner = "o"; repo = "r"; rev = "v1.0"; fetchSubmodules = true; }"#,
            &Scope::default(),
        );
        assert_eq!(parsed.string("owner"), Ok(Some("o")));
        assert_eq!(parsed.string("rev"), Ok(Some("v1.0")));
        assert_eq!(parsed.bool("fetchSubmodules"), Ok(Some(true)));
        assert!(reads(parsed));
    }

    #[test]
    fn with_no_variables_an_interpolated_identity_needs_evaluation() {
        let parsed = parse(
            r#"{ owner = "${name}"; repo = "r"; rev = "v1"; }"#,
            &Scope::default(),
        );
        assert!(parsed.string("owner").is_err());
        assert!(needs_evaluation(parsed));
    }

    #[test]
    fn a_computed_key_needs_evaluation() {
        let parsed = parse(
            r#"{ owner = "o"; repo = "r"; rev = "v1"; ${"x"} = "y"; }"#,
            &Scope::default(),
        );
        assert!(needs_evaluation(parsed));
    }

    #[test]
    fn another_unreadable_attribute_is_left_to_whoever_needs_it() {
        let parsed = parse(
            r#"{ owner = "o"; repo = "r"; rev = "v1"; rootDir = "${dir}"; deepClone = x; }"#,
            &Scope::default(),
        );
        assert!(parsed.string("rootDir").is_err());
        assert!(parsed.bool("deepClone").is_err());
        assert!(reads(parsed));
    }

    #[test]
    fn null_is_unset_only_where_the_fetcher_takes_it_as_the_default() {
        let parsed = parse(
            r#"{ owner = "o"; repo = "r"; rev = "v1"; tag = null; leaveDotGit = null; fetchSubmodules = null; }"#,
            &Scope::default(),
        );
        assert_eq!(parsed.string("tag"), Ok(None));
        assert_eq!(parsed.bool("leaveDotGit"), Ok(None));
        assert!(parsed.bool("fetchSubmodules").is_err());
    }

    #[test]
    fn a_ref_interpolating_the_version_is_kept_as_written() {
        let parsed = parse(
            r#"{ owner = "o"; repo = "r"; rev = "${pname}-${version}"; }"#,
            &rec_scope(),
        );
        assert!(matches!(parsed.get("rev"), Some(Attr::Template(_))));
        assert!(reads(parsed));
    }

    #[test]
    fn other_attributes_resolve_their_variables_but_not_the_version() {
        let parsed = parse(
            r#"{ owner = "${pname}-org"; repo = version; rev = "v1"; }"#,
            &rec_scope(),
        );
        assert_eq!(parsed.string("owner"), Ok(Some("foo-org")));
        assert!(parsed.string("repo").is_err());
        assert!(needs_evaluation(parsed));
    }

    #[test]
    fn a_ref_with_an_unknown_variable_needs_evaluation() {
        let parsed = parse(
            r#"{ owner = "o"; repo = "r"; rev = "v${unknown}"; }"#,
            &rec_scope(),
        );
        assert!(matches!(parsed.get("rev"), Some(Attr::Expression)));
        assert!(needs_evaluation(parsed));
    }

    #[test]
    fn bare_names_resolve_through_the_scope() {
        let scope = Scope {
            vars: vars(&[("pname", "my-pkg")]),
            version_vars: vars(&[("finalAttrs.version", "1.0.0")]),
        };
        let parsed = parse(
            r#"{ repo = pname; owner = "o"; rev = finalAttrs.version; }"#,
            &scope,
        );
        assert_eq!(parsed.string("repo"), Ok(Some("my-pkg")));
        assert!(matches!(
            parsed.get("rev"),
            Some(Attr::Str(StrValue { value, origin: StrOrigin::Variable(name) }))
                if value == "1.0.0" && name == "finalAttrs.version"
        ));
    }

    #[test]
    fn a_bare_name_the_scope_does_not_give_needs_evaluation() {
        let parsed = parse(
            r#"{ repo = pname; owner = "o"; rev = "v1"; }"#,
            &Scope::default(),
        );
        assert!(needs_evaluation(parsed));
    }
}
