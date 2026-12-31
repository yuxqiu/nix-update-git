#![cfg(test)]

use crate::parser::{
    Attr, AttrError, AttrPath, NixFile, NixNode, ParsedAttrs, Scope, StrOrigin, StrValue,
};
use std::collections::HashMap;

fn parse(content: &str) -> NixNode {
    NixFile::parse(content).unwrap().root_node()
}

fn find_attr_set(root: &NixNode) -> Option<NixNode> {
    root.children()
        .into_iter()
        .find(|n| n.kind() == rnix::SyntaxKind::NODE_ATTR_SET)
}

#[test]
fn test_pure_string_content_double_quoted() {
    let content = r#"{ foo = "hello world"; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("foo").unwrap();
    let value = node.attr_value().unwrap();
    assert_eq!(value.pure_string_content(), Some("hello world".to_string()));
}

#[test]
fn test_pure_string_content_indented() {
    let content = "foo = ''\n  hello\n  world\n'';\n";
    let full_content = format!("{{ {} }}", content);
    let root = parse(&full_content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("foo").unwrap();
    let value = node.attr_value().unwrap();
    assert_eq!(
        value.pure_string_content(),
        Some("hello\nworld\n".to_string())
    );
}

#[test]
fn test_pure_string_content_empty() {
    let content = r#"{ foo = ""; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("foo").unwrap();
    let value = node.attr_value().unwrap();
    assert_eq!(value.pure_string_content(), Some(String::new()));
}

#[test]
fn test_pure_string_content_escape_sequences() {
    let content = r#"{ foo = "line1\nline2\ttab"; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("foo").unwrap();
    let value = node.attr_value().unwrap();
    assert_eq!(
        value.pure_string_content(),
        Some("line1\nline2\ttab".to_string())
    );
}

#[test]
fn test_pure_string_content_non_string() {
    let content = "{ foo = 123; }";
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("foo").unwrap();
    let value = node.attr_value().unwrap();
    assert_eq!(value.pure_string_content(), None);
}

#[test]
fn test_pure_string_content_interpolated_returns_none() {
    let content = r#"{ foo = "hello ${name}"; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("foo").unwrap();
    let value = node.attr_value().unwrap();
    assert_eq!(value.pure_string_content(), None);
}

#[test]
fn test_interpolated_string_content_with_vars() {
    let content = r#"{ name = "world"; foo = "hello ${name}"; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("foo").unwrap();
    let value = node.attr_value().unwrap();
    let mut vars = std::collections::HashMap::new();
    vars.insert("name".to_string(), "world".to_string());
    assert_eq!(
        value.interpolated_string_content(&vars),
        Some("hello world".to_string())
    );
}

#[test]
fn test_interpolated_string_content_missing_var_returns_none() {
    let content = r#"{ foo = "hello ${name}"; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("foo").unwrap();
    let value = node.attr_value().unwrap();
    let vars = std::collections::HashMap::new();
    assert_eq!(value.interpolated_string_content(&vars), None);
}

#[test]
fn test_interpolated_string_content_non_string_returns_none() {
    let content = "{ foo = 123; }";
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("foo").unwrap();
    let value = node.attr_value().unwrap();
    let vars = std::collections::HashMap::new();
    assert_eq!(value.interpolated_string_content(&vars), None);
}

#[test]
fn test_has_pin_comment_on_node() {
    let content = r#"
{
  foo = {
    url = "github:owner/repo";
    ref = "v1.0.0"; # pin
  };
}
"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    for node in attr_set.traverse() {
        if node.attr_path() == Some(AttrPath::Static(vec!["foo".to_string(), "ref".to_string()])) {
            assert!(node.has_pin_comment());
        }
    }
}

#[test]
fn test_has_pin_comment_absent() {
    let content = r#"
{
  foo = {
    url = "github:owner/repo";
    ref = "v1.0.0";
  };
}
"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    for node in attr_set.traverse() {
        if node.attr_path() == Some(AttrPath::Static(vec!["foo".to_string(), "ref".to_string()])) {
            assert!(!node.has_pin_comment());
        }
    }
}

#[test]
fn test_follow_comment_absent() {
    let content = "{ src = fetchgit { url = \"https://example.com/repo\"; rev = \"abc123\"; }; }";
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    for node in attr_set.traverse() {
        if node.kind() == rnix::SyntaxKind::NODE_APPLY {
            let name = node.apply_function_name();
            if name.as_deref() == Some("fetchgit") {
                assert_eq!(node.follow_comment(), None);
            }
        }
    }
}

#[test]
fn test_follow_comment_present() {
    let content = "{ src = fetchgit { # follow:branch main\n    url = \"https://example.com/repo\"; rev = \"abc123\"; }; }";
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    for node in attr_set.traverse() {
        if node.kind() == rnix::SyntaxKind::NODE_ATTR_SET
            && let Some(follow) = node.follow_comment()
        {
            assert_eq!(follow, "branch main".to_string());
            return;
        }
    }
    panic!("Expected to find follow:branch main comment on attr set node");
}

#[test]
fn test_apply_function_name_simple() {
    let content = "{ src = fetchgit { url = \"...\"; }; }";
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    for node in attr_set.traverse() {
        if node.kind() == rnix::SyntaxKind::NODE_APPLY {
            assert_eq!(node.apply_function_name(), Some("fetchgit".to_string()));
        }
    }
}

#[test]
fn test_apply_function_name_dotted() {
    let content = "{ src = pkgs.fetchFromGitHub { owner = \"foo\"; repo = \"bar\"; }; }";
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    for node in attr_set.traverse() {
        if node.kind() == rnix::SyntaxKind::NODE_APPLY {
            assert_eq!(
                node.apply_function_name(),
                Some("pkgs.fetchFromGitHub".to_string())
            );
        }
    }
}

#[test]
fn test_apply_function_name_nested() {
    let content = "{ src = lib.getExe (pkgs.fetchgit { url = \"...\"; }); }";
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let found = attr_set
        .traverse()
        .find(|n| n.kind() == rnix::SyntaxKind::NODE_APPLY);
    assert!(found.is_some());
}

#[test]
fn test_apply_argument_set_direct() {
    let content = "{ x = f { foo = \"bar\"; }; }";
    let root = parse(content);
    let apply = root
        .traverse()
        .find(|n| n.kind() == rnix::SyntaxKind::NODE_APPLY)
        .unwrap();
    let arg = apply.apply_argument_set().map(|set| set.attr_set).unwrap();
    assert_eq!(arg.kind(), rnix::SyntaxKind::NODE_ATTR_SET);
    assert!(arg.find_attr_by_key("foo").is_some());
}

#[test]
fn test_apply_argument_set_lambda_wrapped() {
    let content = "{ x = stdenv.mkDerivation (finalAttrs: { version = \"1.0\"; }); }";
    let root = parse(content);
    let apply = root
        .traverse()
        .find(|n| {
            n.kind() == rnix::SyntaxKind::NODE_APPLY
                && n.apply_function_name().as_deref() == Some("stdenv.mkDerivation")
        })
        .unwrap();
    // apply_argument returns None because there's no direct ATTR_SET child
    assert!(apply.apply_argument().is_none());
    // apply_argument_set unwraps the paren/lambda to find the attrset
    let arg = apply.apply_argument_set().map(|set| set.attr_set).unwrap();
    assert_eq!(arg.kind(), rnix::SyntaxKind::NODE_ATTR_SET);
    assert!(arg.find_attr_by_key("version").is_some());
}

#[test]
fn values_and_arguments_are_read_inside_parentheses() {
    let root = parse(r#"{ a = (("s")); x = f ({ foo = 1; }); y = g ((v: ({ bar = 2; }))); }"#);
    let attrs = find_attr_set(&root).unwrap();
    let value = |key| attrs.find_attr_by_key(key).unwrap().attr_value().unwrap();
    assert_eq!(value("a").pure_string_content().as_deref(), Some("s"));
    assert!(
        value("x")
            .apply_argument()
            .unwrap()
            .find_attr_by_key("foo")
            .is_some()
    );
    let y = value("y");
    assert!(y.apply_argument().is_none());
    assert!(
        y.apply_argument_set()
            .map(|set| set.attr_set)
            .unwrap()
            .find_attr_by_key("bar")
            .is_some()
    );
    assert_eq!(
        y.apply_argument_set()
            .and_then(|set| set.lambda_param)
            .as_deref(),
        Some("v")
    );
}

#[test]
fn a_comment_in_the_parentheses_around_a_value_belongs_to_it() {
    let root = parse("{ a = ( # pin\n \"s\"); x = f ( # follow: main\n { }); }");
    let attrs = find_attr_set(&root).unwrap();
    let value = |key| attrs.find_attr_by_key(key).unwrap().attr_value().unwrap();
    assert!(value("a").has_pin_comment());
    let x = value("x").apply_argument().unwrap();
    assert_eq!(x.follow_comment().as_deref(), Some("main"));
}

#[test]
fn the_called_function_is_read_inside_parentheses_and_never_from_an_argument() {
    let root = parse("{ a = (pkgs.fetchgit) { }; b = g x fetchgit; }");
    let attrs = find_attr_set(&root).unwrap();
    let value = |key| attrs.find_attr_by_key(key).unwrap().attr_value().unwrap();
    assert_eq!(
        value("a").apply_function_name().as_deref(),
        Some("pkgs.fetchgit")
    );
    assert_eq!(value("b").apply_function_name(), None);
}

#[test]
fn test_apply_argument_set_lambda_param_present() {
    let content = "{ x = stdenv.mkDerivation (finalAttrs: { version = \"1.0\"; }); }";
    let root = parse(content);
    let apply = root
        .traverse()
        .find(|n| {
            n.kind() == rnix::SyntaxKind::NODE_APPLY
                && n.apply_function_name().as_deref() == Some("stdenv.mkDerivation")
        })
        .unwrap();
    assert_eq!(
        apply.apply_argument_set().and_then(|set| set.lambda_param),
        Some("finalAttrs".to_string())
    );
}

#[test]
fn test_apply_argument_set_no_lambda_param_for_a_direct_set() {
    let content = "{ x = stdenv.mkDerivation rec { version = \"1.0\"; }; }";
    let root = parse(content);
    let apply = root
        .traverse()
        .find(|n| {
            n.kind() == rnix::SyntaxKind::NODE_APPLY
                && n.apply_function_name().as_deref() == Some("stdenv.mkDerivation")
        })
        .unwrap();
    // Direct attrset — no lambda parameter
    assert!(
        apply
            .apply_argument_set()
            .and_then(|set| set.lambda_param)
            .is_none()
    );
}

#[test]
fn test_interpolated_var_affixes_single_var() {
    let content = r#"{ rev = "v${version}"; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("rev").unwrap();
    let value = node.attr_value().unwrap();
    let vars = std::collections::HashMap::new();
    assert_eq!(
        value.interpolated_var_affixes("version", &vars),
        Some(("v".to_string(), String::new()))
    );
}

#[test]
fn test_interpolated_var_affixes_multi_var() {
    let content = r#"{ rev = "${pname}-${version}"; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("rev").unwrap();
    let value = node.attr_value().unwrap();
    let mut vars = std::collections::HashMap::new();
    vars.insert("pname".to_string(), "foo".to_string());
    assert_eq!(
        value.interpolated_var_affixes("version", &vars),
        Some(("foo-".to_string(), String::new()))
    );
}

#[test]
fn test_interpolated_var_affixes_multi_var_with_suffix() {
    let content = r#"{ rev = "${pname}-${version}-release"; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("rev").unwrap();
    let value = node.attr_value().unwrap();
    let mut vars = std::collections::HashMap::new();
    vars.insert("pname".to_string(), "foo".to_string());
    assert_eq!(
        value.interpolated_var_affixes("version", &vars),
        Some(("foo-".to_string(), "-release".to_string()))
    );
}

#[test]
fn test_interpolated_var_affixes_missing_stable_var() {
    let content = r#"{ rev = "${pname}-${version}"; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("rev").unwrap();
    let value = node.attr_value().unwrap();
    let vars = std::collections::HashMap::new();
    // pname not in vars → cannot resolve → None
    assert_eq!(value.interpolated_var_affixes("version", &vars), None);
}

#[test]
fn test_interpolated_var_affixes_target_var_twice() {
    let content = r#"{ rev = "${version}-${version}"; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("rev").unwrap();
    let value = node.attr_value().unwrap();
    let vars = std::collections::HashMap::new();
    // version appears twice → None
    assert_eq!(value.interpolated_var_affixes("version", &vars), None);
}

#[test]
fn test_interpolated_var_affixes_no_target_var() {
    let content = r#"{ rev = "${pname}-src"; }"#;
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("rev").unwrap();
    let value = node.attr_value().unwrap();
    let mut vars = std::collections::HashMap::new();
    vars.insert("pname".to_string(), "foo".to_string());
    // version not present → None
    assert_eq!(value.interpolated_var_affixes("version", &vars), None);
}

#[test]
fn test_interpolated_var_affixes_non_string() {
    let content = "{ foo = 123; }";
    let root = parse(content);
    let attr_set = find_attr_set(&root).unwrap();
    let node = attr_set.find_attr_by_key("foo").unwrap();
    let value = node.attr_value().unwrap();
    let vars = std::collections::HashMap::new();
    assert_eq!(value.interpolated_var_affixes("version", &vars), None);
}

fn parse_attrs(content: &str, scope: &Scope, version_keys: &[&str]) -> ParsedAttrs {
    find_attr_set(&parse(content))
        .unwrap()
        .parse_attrs(scope, version_keys, &[])
}

fn not_literal(key: &str) -> AttrError {
    AttrError::NotLiteral(key.to_string())
}

#[test]
fn a_select_with_an_or_default_names_no_variable_and_quoted_segments_count() {
    let scope = Scope {
        vars: HashMap::from([("finalAttrs.pname".to_string(), "foo".to_string())]),
        version_vars: HashMap::new(),
    };
    let parsed = parse_attrs(
        r#"{ owner = finalAttrs.repo or pname; repo = finalAttrs."pname"; }"#,
        &scope,
        &[],
    );
    assert_eq!(parsed.string("owner"), Err(not_literal("owner")));
    assert_eq!(parsed.string("repo"), Ok(Some("foo")));

    let root = parse(r#"{ a = (pkgs.fetchgit or fetchFromGitHub) { }; b = pkgs."fetchgit" { }; }"#);
    let attrs = find_attr_set(&root).unwrap();
    let value = |key| attrs.find_attr_by_key(key).unwrap().attr_value().unwrap();
    assert_eq!(value("a").apply_function_name(), None);
    assert_eq!(
        value("b").apply_function_name().as_deref(),
        Some("pkgs.fetchgit")
    );
    assert_eq!(value("a").apply_function_short_name(), None);
}

#[test]
fn a_function_is_recognized_by_its_last_name_whatever_it_is_selected_from() {
    let root = parse(
        r#"{ a = (import <nixpkgs> { }).fetchgit { }; b = nixpkgs.legacyPackages.${system}.fetchFromGitHub { }; c = pkgs."stdenv.mkDerivation" { }; }"#,
    );
    let attrs = find_attr_set(&root).unwrap();
    let short = |key| {
        attrs
            .find_attr_by_key(key)
            .unwrap()
            .attr_value()
            .unwrap()
            .apply_function_short_name()
    };
    assert_eq!(short("a").as_deref(), Some("fetchgit"));
    assert_eq!(short("b").as_deref(), Some("fetchFromGitHub"));
    assert_eq!(short("c").as_deref(), Some("stdenv.mkDerivation"));
}

#[test]
fn a_quoted_inherit_sets_its_name() {
    let parsed = ParsedAttrs::of(r#"{ inherit "rev"; inherit (x) hash; }"#);
    assert_eq!(parsed.string("rev"), Err(not_literal("rev")));
    assert_eq!(parsed.string("hash"), Err(not_literal("hash")));
}

#[test]
fn a_pattern_lambda_bound_with_at_has_that_parameter() {
    let root = parse("{ x = f ({ pname, ... }@fa: { version = \"1\"; }); }");
    let attrs = find_attr_set(&root).unwrap();
    let call = attrs.find_attr_by_key("x").unwrap().attr_value().unwrap();
    assert_eq!(
        call.apply_argument_set().unwrap().lambda_param.as_deref(),
        Some("fa")
    );
}

#[test]
fn literals_read_as_their_type() {
    let parsed = ParsedAttrs::of(
        r#"{ url = "https://example.com"; deepClone = false; stripLen = 1; hunks = [ 1 3 ]; excludes = [ "a" "b" ]; }"#,
    );
    assert_eq!(parsed.string("url"), Ok(Some("https://example.com")));
    assert_eq!(parsed.bool("deepClone"), Ok(Some(false)));
    assert_eq!(parsed.int("stripLen"), Ok(Some(1)));
    assert_eq!(parsed.int_list("hunks"), Ok(Some(vec![1, 3])));
    assert_eq!(
        parsed.string_list("excludes"),
        Ok(Some(vec!["a".to_string(), "b".to_string()]))
    );
    assert_eq!(parsed.string("rev"), Ok(None));
}

#[test]
fn a_string_in_the_file_is_written_with_its_range() {
    let content = r#"{ rev = "v1.0"; }"#;
    let parsed = ParsedAttrs::of(content);
    let (value, range) = parsed.written("rev").unwrap();
    assert_eq!(value, "v1.0");
    assert_eq!(&content[range.start..range.end], r#""v1.0""#);
}

#[test]
fn a_literal_of_another_type_is_not_a_value_of_the_type_asked_for() {
    let parsed = ParsedAttrs::of(r#"{ owner = true; stripLen = "1"; hunks = [ "1" ]; }"#);
    assert_eq!(
        parsed.string("owner"),
        Err(AttrError::NotA {
            key: "owner".to_string(),
            expected: "string"
        })
    );
    assert!(matches!(
        parsed.int("stripLen"),
        Err(AttrError::NotA { .. })
    ));
    assert!(matches!(
        parsed.int_list("hunks"),
        Err(AttrError::NotA { .. })
    ));
}

#[test]
fn an_expression_cannot_be_read() {
    let parsed = ParsedAttrs::of(
        r#"{ a = x; b = x.y; c = "${x}"; d = f x; e = -1; f = 1.5; inherit g; inherit (s) h; }"#,
    );
    for key in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        assert_eq!(parsed.string(key), Err(not_literal(key)), "{key}");
    }
}

#[test]
fn null_reads_as_unset_only_for_a_nullable_key() {
    let content = "{ leaveDotGit = null; fetchSubmodules = null; }";
    let parsed = ParsedAttrs::of(content);
    assert_eq!(
        parsed.bool("leaveDotGit"),
        Err(AttrError::Null("leaveDotGit".to_string()))
    );
    let parsed = find_attr_set(&parse(content)).unwrap().parse_attrs(
        &Scope::default(),
        &[],
        &["leaveDotGit"],
    );
    assert_eq!(parsed.bool("leaveDotGit"), Ok(None));
    assert!(parsed.get("leaveDotGit").is_none());
    assert!(parsed.is_null("leaveDotGit"));
    assert_eq!(
        parsed.bool("fetchSubmodules"),
        Err(AttrError::Null("fetchSubmodules".to_string()))
    );
}

#[test]
fn names_resolve_through_the_scope() {
    let scope = Scope {
        vars: HashMap::from([
            ("pname".to_string(), "foo".to_string()),
            ("finalAttrs.pname".to_string(), "foo".to_string()),
        ]),
        version_vars: HashMap::from([("version".to_string(), "1.0".to_string())]),
    };
    let parsed = parse_attrs(
        r#"{ repo = pname; owner = finalAttrs.pname; name = "${pname}-x"; rev = version; other = version; tag = "v${version}"; }"#,
        &scope,
        &["rev", "tag"],
    );
    assert!(matches!(
        parsed.get("repo"),
        Some(Attr::Str(StrValue { value, origin: StrOrigin::Variable(name) })) if value == "foo" && name == "pname"
    ));
    assert_eq!(parsed.string("owner"), Ok(Some("foo")));
    assert_eq!(
        parsed.written("name").map(|(value, _)| value),
        Some("foo-x")
    );
    assert_eq!(parsed.string("rev"), Ok(Some("1.0")));
    // Only the version keys may name the version.
    assert_eq!(parsed.string("other"), Err(not_literal("other")));
    assert!(matches!(parsed.get("tag"), Some(Attr::Template(_))));
    assert_eq!(parsed.string("tag"), Err(not_literal("tag")));
}

#[test]
fn quoted_nested_and_computed_keys() {
    let parsed = ParsedAttrs::of(r#"{ "postFetch" = "rm -r x"; rev."x" = "v9"; }"#);
    assert_eq!(parsed.string("postFetch"), Ok(Some("rm -r x")));
    assert_eq!(parsed.string("rev"), Err(not_literal("rev")));

    let parsed = ParsedAttrs::of(r#"{ env."A_${x}" = "1"; }"#);
    assert!(!parsed.has_computed_key());
    assert_eq!(parsed.string("env"), Err(not_literal("env")));

    let parsed = ParsedAttrs::of(r#"{ ${"tag"} = "t"; rev = "v1"; }"#);
    assert!(parsed.has_computed_key());
    assert_eq!(parsed.string("rev"), Ok(Some("v1")));
    assert_eq!(parsed.string("postFetch"), Err(not_literal("postFetch")));
}

#[test]
fn an_attribute_path_is_static_or_computed() {
    let root = parse(r#"{ a."b" = 1; ${x} = 2; inherit c; }"#);
    let paths: Vec<_> = find_attr_set(&root)
        .unwrap()
        .children()
        .iter()
        .map(NixNode::attr_path)
        .collect();
    assert_eq!(
        paths,
        [
            Some(AttrPath::Static(vec!["a".to_string(), "b".to_string()])),
            Some(AttrPath::Computed { named: vec![] }),
            None,
        ]
    );
}

#[test]
fn a_comment_belongs_to_the_attribute_on_its_line_or_below_it() {
    let root = parse(
        "{ a = \"1\"; # pin\n b = (f { }); # pin\n c = { }; d = 1; # pin\n # pin\n\n # why\n e = 1;\n g = 1; /* x */ # pin\n h = 1;\n inherit x; # pin\n i = 1;\n}",
    );
    let attrs = find_attr_set(&root).unwrap();
    assert!(!attrs.has_pin_comment());
    for (key, pinned) in [
        ("a", true),
        ("b", true),
        ("c", false),
        ("d", true),
        ("e", true),
        ("g", true),
        ("h", false),
        ("i", false),
    ] {
        let attr = attrs.find_attr_by_key(key).unwrap();
        assert_eq!(attr.has_pin_comment(), pinned, "{key}");
        assert_eq!(
            attr.attr_value().unwrap().has_pin_comment(),
            pinned,
            "{key}"
        );
    }
    let argument = attrs.find_attr_by_key("b").unwrap().attr_value().unwrap();
    assert!(!argument.apply_argument().unwrap().has_pin_comment());
}

#[test]
fn a_comment_after_the_opening_brace_or_with_nothing_below_belongs_to_the_set() {
    for source in [
        "{ # pin\n a = 1; }",
        "{ a = 1;\n # pin\n}",
        "{\n # pin\n}",
        "rec # pin\n { a = 1; }",
        "rec\n # pin\n { a = 1; }",
    ] {
        let attrs = find_attr_set(&parse(source)).unwrap();
        assert!(attrs.has_pin_comment(), "{source}");
        if let Some(attr) = attrs.find_attr_by_key("a") {
            assert!(!attr.has_pin_comment(), "{source}");
        }
    }
}
