pub mod derivation;
pub mod fetcher;
pub mod flake_input;
mod follow;
mod plan;
pub mod traits;

pub use derivation::DerivationRule;
pub use fetcher::FetcherRule;
pub use flake_input::{FlakeInputRule, InputSource};
pub use traits::{CheckResult, Problem, RuleRegistry, Update, UpdateGroup, UpdateRule};

/// One entry in the rule registry: the id `--rule` names it by, whether it
/// runs by default, and which rule it is.
///
/// Adding a rule means adding one entry here: `cli.rs` builds `--rule`'s
/// values and default from `RULES`, and `build_registry` builds the rules.
/// The `src` of a call of a function listed here belongs to its derivation
/// rule when that rule is enabled and the call's `version` is shaped like
/// a version: a git fetcher there moves with the derivation rule, a URL
/// fetcher there moves the `version` with its URL. The fetcher rule reads
/// the `src` of any other such call as pinned: an empty hash is filled, the
/// ref or URL never moves, and a `# follow:` there is a problem.
pub struct RuleDescriptor {
    pub id: &'static str,
    pub default_enabled: bool,
    pub rule: RuleKind,
}

/// Which rule a `RuleDescriptor` registers.
pub enum RuleKind {
    /// The inputs of a flake that is not generated.
    Flake,
    /// The inputs a module sets for flake-file.
    FlakeFile,
    Fetcher,
    /// A `DerivationRule` for these nixpkgs function names.
    Derivation(&'static [&'static str]),
}

impl RuleKind {
    /// The rule, in a run of the rules `enabled`.
    fn build(&self, enabled: &[&RuleDescriptor]) -> Box<dyn UpdateRule> {
        match self {
            Self::Flake => Box::new(FlakeInputRule(InputSource::Flake)),
            Self::FlakeFile => Box::new(FlakeInputRule(InputSource::FlakeFileModule)),
            Self::Fetcher => Box::new(FetcherRule::new(
                functions_of(enabled.iter().copied()).collect(),
            )),
            Self::Derivation(functions) => Box::new(DerivationRule::new(functions)),
        }
    }
}

/// Every derivation function name a rule in `RULES` reads, whether or not
/// that rule is enabled.
pub fn derivation_functions() -> impl Iterator<Item = &'static str> {
    functions_of(RULES.iter())
}

/// The derivation function names the rules `descriptors` read.
fn functions_of<'a>(
    descriptors: impl Iterator<Item = &'a RuleDescriptor>,
) -> impl Iterator<Item = &'static str> {
    descriptors
        .flat_map(|descriptor| match descriptor.rule {
            RuleKind::Derivation(functions) => functions,
            RuleKind::Flake | RuleKind::FlakeFile | RuleKind::Fetcher => &[],
        })
        .copied()
}

pub const RULES: &[RuleDescriptor] = &[
    RuleDescriptor {
        id: "flake",
        default_enabled: true,
        rule: RuleKind::Flake,
    },
    RuleDescriptor {
        id: "flake-file",
        default_enabled: false,
        rule: RuleKind::FlakeFile,
    },
    RuleDescriptor {
        id: "fetcher",
        default_enabled: true,
        rule: RuleKind::Fetcher,
    },
    RuleDescriptor {
        id: "mk-derivation",
        default_enabled: true,
        rule: RuleKind::Derivation(&["mkDerivation"]),
    },
    RuleDescriptor {
        id: "build-vim-plugin",
        default_enabled: true,
        rule: RuleKind::Derivation(&["buildVimPlugin"]),
    },
    RuleDescriptor {
        id: "build-rust-package",
        default_enabled: false,
        rule: RuleKind::Derivation(&["buildRustPackage"]),
    },
    RuleDescriptor {
        id: "build-go-module",
        default_enabled: false,
        rule: RuleKind::Derivation(&["buildGoModule", "buildGoPackage"]),
    },
    RuleDescriptor {
        id: "build-python-package",
        default_enabled: false,
        rule: RuleKind::Derivation(&["buildPythonPackage", "buildPythonApplication"]),
    },
    RuleDescriptor {
        id: "build-dune-package",
        default_enabled: false,
        rule: RuleKind::Derivation(&["buildDunePackage"]),
    },
    RuleDescriptor {
        id: "build-npm-package",
        default_enabled: false,
        rule: RuleKind::Derivation(&["buildNpmPackage"]),
    },
    RuleDescriptor {
        id: "build-mix-package",
        default_enabled: false,
        rule: RuleKind::Derivation(&["buildMixPackage"]),
    },
    RuleDescriptor {
        id: "build-rebar3-release",
        default_enabled: false,
        rule: RuleKind::Derivation(&["buildRebar3Release"]),
    },
    RuleDescriptor {
        id: "build-gem",
        default_enabled: false,
        rule: RuleKind::Derivation(&["buildGem"]),
    },
    RuleDescriptor {
        id: "build-haskell-package",
        default_enabled: false,
        rule: RuleKind::Derivation(&["buildHaskellPackage", "mkHaskellPackage"]),
    },
    RuleDescriptor {
        id: "build-emscripten-package",
        default_enabled: false,
        rule: RuleKind::Derivation(&["buildEmscriptenPackage"]),
    },
];

/// The `all` value of `--rule`, meaning every registered rule.
pub const ALL_RULES_SENTINEL: &str = "all";

/// Rule ids enabled by default (`--rule`'s default).
#[must_use]
pub fn default_rule_ids() -> Vec<String> {
    RULES
        .iter()
        .filter(|r| r.default_enabled)
        .map(|r| r.id.to_string())
        .collect()
}

/// All valid `--rule` values: every registered rule id, plus `all`.
#[must_use]
pub fn rule_value_names() -> Vec<&'static str> {
    RULES
        .iter()
        .map(|r| r.id)
        .chain(std::iter::once(ALL_RULES_SENTINEL))
        .collect()
}

/// Builds a `RuleRegistry` containing the rules named in `requested`
/// (`"all"` enables every registered rule). Shared by the CLI and the
/// snapshot harness.
#[must_use]
pub fn build_registry(requested: &[String]) -> RuleRegistry {
    let all = requested.iter().any(|r| r == ALL_RULES_SENTINEL);
    let enabled: Vec<&RuleDescriptor> = RULES
        .iter()
        .filter(|rule| all || requested.iter().any(|r| r == rule.id))
        .collect();
    let mut registry = RuleRegistry::new();
    for rule in &enabled {
        registry.register_boxed(rule.rule.build(&enabled));
    }
    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// `build_registry` matches by string equality against `RuleDescriptor::id`,
    /// so a copy-pasted duplicate id would silently double-register a rule
    /// (double-run `check`, duplicate/overlapping `Update`s) instead of
    /// failing to compile. Assert uniqueness explicitly, as
    /// `forge::tests::test_forge_fn_names_are_unique` does for forges.
    #[test]
    fn test_rule_ids_are_unique() {
        let ids: HashSet<&str> = RULES.iter().map(|r| r.id).collect();
        assert_eq!(
            ids.len(),
            RULES.len(),
            "duplicate RuleDescriptor::id in RULES"
        );
    }

    /// A function read by two derivation rules would be updated twice.
    #[test]
    fn derivation_functions_are_unique() {
        let functions: Vec<&str> = derivation_functions().collect();
        let unique: HashSet<&str> = functions.iter().copied().collect();
        assert_eq!(unique.len(), functions.len(), "{functions:?}");
    }

    mod placement {
        use super::super::*;
        use crate::parser::NixFile;
        use crate::remote::{HashRequest, SourceTree};
        use crate::rules::plan::test_support::{
            FixedRemote, NEW_NIX32, NEW_SRI, edit, labels, refs,
        };
        use crate::utils::TarballRoot;

        const SHA: &str = "1111111111111111111111111111111111111111";

        /// Every edit and problem of `source` when the rules `rules` run and
        /// every repository has the tags `v1.0` and `v2.0`.
        fn run(rules: &[&str], source: &str) -> (Vec<(String, String)>, Vec<Problem>, FixedRemote) {
            let remote = FixedRemote::new(refs(&[("v1.0", SHA), ("v2.0", SHA)]));
            let rules: Vec<String> = rules.iter().map(|rule| (*rule).to_string()).collect();
            let root = NixFile::parse(source).unwrap().root_node();
            let (groups, problems) = build_registry(&rules).check_all(&root, &remote);
            let edits = groups
                .iter()
                .flat_map(|group| labels(&group.updates))
                .collect();
            (edits, problems, remote)
        }

        #[test]
        fn flake_file_inputs_are_read_only_by_their_own_rule() {
            let source = r#"{ flake-file.inputs.x.url = "github:o/x?ref=v1.0"; }"#;
            let defaults = defaults();
            let defaults: Vec<&str> = defaults.iter().map(String::as_str).collect();
            for (rules, updates) in [(&defaults[..], 0), (&["flake-file"], 1), (&["all"], 1)] {
                let (edits, problems, _) = run(rules, source);
                assert!(problems.is_empty(), "{problems:?}");
                assert_eq!(edits.len(), updates, "{rules:?}: {edits:?}");
            }
        }

        fn defaults() -> Vec<String> {
            default_rule_ids()
        }

        const RUST_GIT_SRC: &str = r#"rustPlatform.buildRustPackage rec {
  version = "v1.0";
  src = fetchFromGitHub { owner = "o"; repo = "r"; tag = "v1.0"; hash = ""; };
}"#;

        #[test]
        fn a_git_src_of_a_disabled_rule_fills_its_empty_hash_where_it_is() {
            let defaults = defaults();
            let rules: Vec<&str> = defaults.iter().map(String::as_str).collect();
            let (edits, problems, remote) = run(&rules, RUST_GIT_SRC);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(edits, [edit("fetchFromGitHub.hash", NEW_SRI)]);
            assert_eq!(
                remote.asked(),
                [HashRequest::Source(SourceTree::Tarball {
                    url: "https://github.com/o/r/archive/refs/tags/v1.0.tar.gz".to_string(),
                    root: TarballRoot::Stripped
                })]
            );
        }

        #[test]
        fn a_git_src_of_an_enabled_rule_moves_with_its_version() {
            let (edits, problems, _) = run(&["all"], RUST_GIT_SRC);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(
                edits,
                [
                    edit("buildRustPackage.version", "v2.0"),
                    edit("fetchFromGitHub.tag", "v2.0"),
                    edit("fetchFromGitHub.hash", NEW_SRI),
                ]
            );
        }

        #[test]
        fn a_follow_waits_for_the_rule_of_its_derivation() {
            let source = r#"rustPlatform.buildRustPackage rec {
  version = "1.0";
  src = fetchFromGitHub { # follow:branch main
    owner = "o"; repo = "r"; rev = "v1.0"; hash = "sha256-old"; };
}"#;
            let (edits, problems, remote) = run(&["fetcher"], source);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(edits, []);
            assert_eq!(remote.asked(), []);

            let (edits, problems, _) = run(&["build-rust-package"], source);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(edits.len(), 2, "{edits:?}");
        }

        const TARBALL_SRC: &str = r#"stdenv.mkDerivation rec {
  version = "1.0";
  src = fetchTarball { url = "https://github.com/o/r/archive/v1.0.tar.gz"; sha256 = "old"; };
}"#;

        #[test]
        fn a_url_src_of_a_disabled_rule_stays() {
            let (edits, problems, remote) = run(&["fetcher"], TARBALL_SRC);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(edits, []);
            assert_eq!(remote.asked(), []);
        }

        #[test]
        fn a_url_src_of_an_enabled_rule_moves_with_its_version() {
            let (edits, problems, _) = run(&["fetcher", "mk-derivation"], TARBALL_SRC);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(
                edits,
                [
                    edit("mkDerivation.version", "2.0"),
                    edit(
                        "fetchTarball.url",
                        "https://github.com/o/r/archive/v2.0.tar.gz"
                    ),
                    edit("fetchTarball.sha256", NEW_NIX32),
                ]
            );
        }

        #[test]
        fn a_follow_on_a_source_that_needs_evaluation_is_a_problem() {
            for call in [
                r#"fetchgit { url = "u"; rev = "v1.0-${system}"; hash = "h"; }"#,
                r#"fetchgit { url = "u"; ${key} = "v1.0"; hash = "h"; }"#,
                r#"fetchTarball { url = "https://github.com/o/r/archive/${rev}.tar.gz"; sha256 = "h"; }"#,
            ] {
                for (before, after) in [
                    ("", ""),
                    (
                        r#"stdenv.mkDerivation rec { version = "1.0"; src = "#,
                        "; }",
                    ),
                ] {
                    let source = format!("{before}{call}{after}");
                    let (edits, problems, _) = run(&["fetcher", "mk-derivation"], &source);
                    assert_eq!(edits, [], "{source}");
                    assert!(problems.is_empty(), "{source}: {problems:?}");

                    let source = source.replace("url =", "# follow:regex v.*\n url =");
                    let (edits, problems, remote) = run(&["fetcher", "mk-derivation"], &source);
                    assert_eq!(edits, [], "{source}");
                    assert!(
                        matches!(&problems[..], [Problem::FollowUnsupported { .. }]),
                        "{source}: {problems:?}"
                    );
                    assert_eq!(remote.asked(), []);

                    let source = source.replace("url =", "# pin\n url =");
                    let (_, problems, _) = run(&["fetcher", "mk-derivation"], &source);
                    assert!(problems.is_empty(), "{source}: {problems:?}");
                }
            }
        }

        #[test]
        fn a_follow_on_a_call_without_a_written_argument_set_is_a_problem() {
            for function in ["fetchgit", "fetchTarball"] {
                for source in [
                    format!("{{ x = {function} args; # C\n }}"),
                    format!(
                        "stdenv.mkDerivation {{ version = \"1.0\"; src = {function} (a // {{ }}); # C\n }}"
                    ),
                ] {
                    let rules = ["fetcher", "mk-derivation"];
                    let (_, problems, _) = run(&rules, &source);
                    assert!(problems.is_empty(), "{source}: {problems:?}");
                    let (_, problems, _) = run(&rules, &source.replace('C', "follow:semver ^1"));
                    assert!(
                        matches!(&problems[..], [Problem::FollowUnsupported { .. }]),
                        "{source}: {problems:?}"
                    );
                }
            }
        }

        /// The `rev`s written for a derivation with the source `src`, its
        /// comments at the places `P1` to `P9` replaced by `comment` at `place`.
        fn revs_with_comment(place: &str, comment: &str) -> Vec<(String, String)> {
            let mut source = r#"{
P1
x = stdenv.mkDerivation { P2
  P3
  pname = "p"; P4
  version = "1.0"; P5
  src = fetchgit { P6
    url = "u";
    rev = "v1.0"; hash = "h"; P7
  }; P8
  P9
  vendored = fetchgit { url = "u"; rev = "v1.0"; hash = "h"; }; P0
}; }"#
                .replace(place, comment);
            for other in 0..10 {
                source = source.replace(&format!("P{other}"), "");
            }
            let (edits, problems, _) = run(&["fetcher", "mk-derivation"], &source);
            assert!(problems.is_empty(), "{place}: {problems:?}");
            edits
                .into_iter()
                .filter(|(field, _)| field == "fetchgit.rev")
                .collect()
        }

        #[test]
        fn a_comment_moves_only_the_source_it_is_about() {
            let head = "a".repeat(40);
            let newest = || edit("fetchgit.rev", "v2.0");
            let followed = || edit("fetchgit.rev", &head);
            for place in ["P1", "P2", "P5", "P6", "P7", "P8"] {
                let follow = revs_with_comment(place, "# follow:branch main");
                assert_eq!(follow, [followed(), newest()], "{place}");
                assert_eq!(revs_with_comment(place, "# pin"), [newest()], "{place}");
            }
            for place in ["P9", "P0"] {
                let follow = revs_with_comment(place, "# follow:branch main");
                assert_eq!(follow, [newest(), followed()], "{place}");
                assert_eq!(revs_with_comment(place, "# pin"), [newest()], "{place}");
            }
            for place in ["P3", "P4"] {
                let follow = revs_with_comment(place, "# follow:branch main");
                assert_eq!(follow, [newest(), newest()], "{place}");
            }
        }

        #[test]
        fn a_comment_above_a_fetcher_call_is_about_it() {
            for above in ["# pin\n", "\n# pin\n", "a = 1; # x\n# pin\n"] {
                let source = format!(
                    r#"{{ {above} x = fetchgit {{ url = "u"; rev = "v1.0"; hash = "h"; }}; }}"#
                );
                let (edits, _, _) = run(&["fetcher"], &source);
                assert_eq!(edits.is_empty(), !above.starts_with('#'), "{source}");
            }
        }

        #[test]
        fn a_url_src_moves_without_a_version_that_names_another_ref() {
            // The repository has no tag v1.0.
            let source = TARBALL_SRC.replace(r#"version = "1.0""#, r#"version = "3.0""#);
            let (edits, problems, _) = run(&["all"], &source);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(
                edits,
                [
                    edit(
                        "fetchTarball.url",
                        "https://github.com/o/r/archive/v2.0.tar.gz"
                    ),
                    edit("fetchTarball.sha256", NEW_NIX32),
                ]
            );
        }

        #[test]
        fn a_url_src_follows_with_its_version() {
            let old = "https://github.com/o/r/archive/v1.0.tar.gz";
            for (directive, edits) in [
                (
                    "regex v2.*",
                    vec![
                        edit("mkDerivation.version", "2.0"),
                        edit("fetchTarball.url", &old.replace("v1.0", "v2.0")),
                    ],
                ),
                (
                    "branch main",
                    vec![edit(
                        "fetchTarball.url",
                        &old.replace("v1.0", &"a".repeat(40)),
                    )],
                ),
            ] {
                let source = TARBALL_SRC.replace(
                    "src = fetchTarball {",
                    &format!("src = fetchTarball {{ # follow:{directive}\n"),
                );
                let (found, problems, _) = run(&["all"], &source);
                assert!(problems.is_empty(), "{problems:?}");
                assert_eq!(found[..found.len() - 1], edits, "{directive}");
            }
        }

        #[test]
        fn the_src_of_a_derivation_whose_version_is_no_version_is_pinned() {
            let git = r#"stdenv.mkDerivation rec {
  version = "unstable";
  src = fetchFromGitHub { owner = "o"; repo = "r"; tag = "v1.0"; hash = ""; };
}"#;
            let (edits, problems, _) = run(&["all"], git);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(edits, [edit("fetchFromGitHub.hash", NEW_SRI)]);

            let url = TARBALL_SRC.replace(r#"version = "1.0""#, r#"version = "unstable""#);
            let (edits, problems, _) = run(&["all"], &url);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(edits, []);
        }

        #[test]
        fn a_pinned_src_with_an_empty_hash_and_nothing_to_hash_is_a_problem() {
            for git_ref in ["", r#"rev = "";"#] {
                let source = format!(
                    r#"rustPlatform.buildRustPackage rec {{
  version = "1.0";
  src = fetchgit {{ url = "https://e.org/r"; {git_ref} hash = ""; }};
}}"#
                );
                let (edits, problems, _) = run(&["fetcher"], &source);
                assert_eq!(edits, []);
                assert!(
                    matches!(&problems[..], [Problem::NothingToHash { .. }]),
                    "{git_ref}: {problems:?}"
                );
            }
        }

        #[test]
        fn a_parenthesized_src_is_read_like_any_other() {
            let git = r#"stdenv.mkDerivation rec {
  version = "v1.0";
  src = (fetchFromGitHub { owner = "o"; repo = "r"; tag = "v1.0"; hash = "sha256-old"; });
}"#;
            let (edits, problems, _) = run(&["all"], git);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(
                edits,
                [
                    edit("mkDerivation.version", "v2.0"),
                    edit("fetchFromGitHub.tag", "v2.0"),
                    edit("fetchFromGitHub.hash", NEW_SRI),
                ]
            );

            let url = TARBALL_SRC
                .replace("src = fetchTarball {", "src = (fetchTarball {")
                .replace("; };\n}", "; });\n}");
            let (edits, _, _) = run(&["all"], &url);
            assert_eq!(edits.len(), 3, "{edits:?}");
        }
    }
}
