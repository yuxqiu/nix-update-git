//! The hash of a derivation's dependencies (`cargoHash`, `npmDepsHash`),
//! which changes with the lockfile in its source.

use crate::parser::{Attr, NixNode, ParsedAttrs, Scope};
use crate::remote::{HashRequest, Lockfile, LockfileKind, SourceTree};
use crate::rules::fetcher::Unreproducible;
use crate::rules::plan::{HashFields, Plan, SourceAt};
use crate::rules::traits::Problem;

/// The dependency hash of a call, and what of the call decides it.
pub struct Dependencies {
    kind: DependencyKind,
    parsed: ParsedAttrs,
}

#[derive(Clone, Copy)]
enum DependencyKind {
    /// `cargoHash` of `buildRustPackage`.
    Cargo,
    /// `npmDepsHash` of `buildNpmPackage`.
    Npm,
}

impl DependencyKind {
    const fn hash_key(self) -> &'static str {
        match self {
            Self::Cargo => "cargoHash",
            Self::Npm => "npmDepsHash",
        }
    }
}

/// The attributes for which `null` reads as unset: `buildRustPackage`
/// (`pkgs/build-support/rust/build-rust-package/default.nix`) and
/// `buildNpmPackage` (`pkgs/build-support/node/build-npm-package/default.nix`)
/// take it as their default.
const NULLABLE: &[&str] = &[
    "cargoHash",
    "cargoDeps",
    "cargoLock",
    "cargoVendorDir",
    "sourceRoot",
    "cargoRoot",
    "srcs",
];

/// The attributes `buildRustPackage` gives `fetchCargoVendor` that change the
/// lockfile it reads, and those that replace `cargoHash`.
const CARGO_CHANGES: &[&str] = &[
    "cargoDeps",
    "cargoLock",
    "cargoVendorDir",
    "cargoPatches",
    "depsExtraArgs",
    "srcs",
    "preUnpack",
    "unpackPhase",
    "postUnpack",
];

/// The attributes `buildNpmPackage` gives `fetchNpmDeps` that change the
/// lockfile it reads, and the one that replaces `npmDepsHash`.
const NPM_CHANGES: &[&str] = &["npmDeps", "srcs", "prePatch", "patches", "postPatch"];

impl Dependencies {
    /// The dependencies of a call of `function` with the arguments `arg`, or
    /// `None` when the function has no dependency hash this tool computes.
    pub(super) fn read(function: &str, arg: &NixNode, scope: &Scope) -> Option<Self> {
        let kind = match function {
            "buildRustPackage" => DependencyKind::Cargo,
            "buildNpmPackage" => DependencyKind::Npm,
            _ => return None,
        };
        let parsed = arg.parse_attrs(scope, &[], NULLABLE);
        Some(Self { kind, parsed })
    }

    fn hash_fields(&self) -> HashFields {
        let (function, uncomputed): (_, &[_]) = match self.kind {
            DependencyKind::Cargo => ("buildRustPackage", &["cargoSha256"]),
            DependencyKind::Npm => ("buildNpmPackage", &[]),
        };
        HashFields::read(function, &[self.kind.hash_key()], uncomputed, &self.parsed)
    }

    /// Whether a computed key (`${x} = ...;`) may be the hash: the call sets
    /// neither it nor what nixpkgs takes instead.
    fn hash_may_be_computed(&self) -> bool {
        let instead: &[_] = match self.kind {
            DependencyKind::Cargo => &["cargoDeps", "cargoLock", "cargoVendorDir"],
            DependencyKind::Npm => &["npmDeps"],
        };
        let unset = |key| self.parsed.get(key).is_none();
        self.parsed.has_computed_key()
            && unset(self.kind.hash_key())
            && instead.iter().copied().all(unset)
    }

    /// The lockfile as the source holds it, or why nixpkgs reads another one.
    fn lockfile(&self) -> Result<Lockfile, Unreproducible> {
        match self.kind {
            DependencyKind::Cargo => cargo_lockfile(&self.parsed),
            DependencyKind::Npm => npm_lockfile(&self.parsed),
        }
    }

    /// `plan`, which leaves the source at `source_url` where `at` says, with
    /// the dependency hash it needs there. `src` gives what to fetch for the
    /// source at a ref or URL.
    pub(crate) fn plan(
        &self,
        plan: Plan,
        source_url: &str,
        at: SourceAt<'_>,
        src: impl FnOnce(&str) -> Result<SourceTree, Unreproducible>,
    ) -> Result<Plan, Problem> {
        let url = format!("the dependencies of {source_url}");
        if matches!(at, SourceAt::Moved(_)) && self.hash_may_be_computed() {
            let key = self.kind.hash_key();
            return Err(Problem::HashNotLiteral { url, key });
        }
        plan.with_dependencies(self.hash_fields(), &url, at, |at| {
            Ok(HashRequest::Dependencies {
                lockfile: self.lockfile()?,
                src: src(at)?,
            })
        })
    }
}

fn cargo_lockfile(parsed: &ParsedAttrs) -> Result<Lockfile, Unreproducible> {
    require_unset(parsed, CARGO_CHANGES)?;
    let source_root = source_root(parsed)?;
    let cargo_root = parsed.string("cargoRoot")?.unwrap_or_default();
    Ok(Lockfile {
        dir: [source_root, cargo_root]
            .into_iter()
            .filter(|dir| !dir.is_empty())
            .collect::<Vec<_>>()
            .join("/"),
        kind: LockfileKind::Cargo,
    })
}

fn npm_lockfile(parsed: &ParsedAttrs) -> Result<Lockfile, Unreproducible> {
    require_unset(parsed, NPM_CHANGES)?;
    let fetcher_version = parsed.int("npmDepsFetcherVersion")?.unwrap_or(1);
    // `validFetcherVersions` in nixpkgs' `prefetch-npm-deps/default.nix`.
    if !matches!(fetcher_version, 1 | 2) {
        return Err(Unreproducible::Sets("npmDepsFetcherVersion"));
    }
    Ok(Lockfile {
        dir: source_root(parsed)?.to_string(),
        kind: LockfileKind::Npm(prefetch_npm_deps::Options {
            fetcher_version,
            force_git_deps: parsed.bool("forceGitDeps")?.unwrap_or(false),
            force_empty_cache: parsed.bool("forceEmptyCache")?.unwrap_or(false),
        }),
    })
}

/// Checks that each of `keys` is unset, `""` or `[ ]`.
fn require_unset(parsed: &ParsedAttrs, keys: &[&'static str]) -> Result<(), Unreproducible> {
    for &key in keys {
        match parsed.get(key) {
            // Fails when a computed key may be `key`.
            None => {
                parsed.string(key)?;
            }
            Some(Attr::Str(value)) if value.value.is_empty() => {}
            Some(Attr::List(items)) if items.is_empty() => {}
            Some(_) => return Err(Unreproducible::Sets(key)),
        }
    }
    Ok(())
}

/// The directory of the source that `sourceRoot` names. Its first component
/// is the name the source is unpacked as (`source/sub`, `${src.name}/sub`).
fn source_root(parsed: &ParsedAttrs) -> Result<&str, Unreproducible> {
    let root = parsed.string("sourceRoot")?.unwrap_or_default();
    Ok(root
        .split_once('/')
        .map_or("", |(_, dir)| dir.trim_end_matches('/')))
}

#[cfg(test)]
mod tests {
    use crate::remote::{HashRequest, Lockfile, LockfileKind, SourceTree};
    use crate::rules::plan::test_support::{FixedRemote, NEW_SRI, apply_node, edit, labels, refs};
    use crate::rules::traits::{Problem, UpdateRule};
    use crate::rules::{DerivationRule, Update};
    use crate::utils::TarballRoot;

    const SHA: &str = "1111111111111111111111111111111111111111";

    fn check(function: &'static str, source: &str) -> (Vec<Update>, Vec<Problem>, FixedRemote) {
        let remote = FixedRemote::new(refs(&[("v1.0", SHA), ("v1.1", SHA)]));
        let functions: &'static [&'static str] = match function {
            "buildRustPackage" => &["buildRustPackage"],
            _ => &["buildNpmPackage"],
        };
        let result = DerivationRule::new(functions).check(&apply_node(source, function), &remote);
        let edits = result.groups.into_iter().flat_map(|group| group.updates);
        (edits.collect(), result.problems, remote)
    }

    fn package(function: &str, attrs: &str) -> String {
        format!(
            r#"{function} rec {{
  version = "1.0";
  src = fetchFromGitHub {{ owner = "o"; repo = "r"; tag = "v${{version}}"; hash = "sha256-old"; }};
  {attrs}
}}"#
        )
    }

    fn source(tag: &str) -> SourceTree {
        SourceTree::Tarball {
            url: format!("https://github.com/o/r/archive/refs/tags/{tag}.tar.gz"),
            root: TarballRoot::Stripped,
        }
    }

    fn dependencies(tag: &str, dir: &str, kind: LockfileKind) -> HashRequest {
        HashRequest::Dependencies {
            src: source(tag),
            lockfile: Lockfile {
                dir: dir.to_string(),
                kind,
            },
        }
    }

    const NPM: LockfileKind = LockfileKind::Npm(prefetch_npm_deps::Options {
        fetcher_version: 1,
        force_git_deps: false,
        force_empty_cache: false,
    });

    #[test]
    fn the_dependency_hash_moves_with_the_version() {
        for (function, key, kind) in [
            ("buildRustPackage", "cargoHash", LockfileKind::Cargo),
            ("buildNpmPackage", "npmDepsHash", NPM),
        ] {
            let text = package(function, &format!(r#"{key} = "sha256-old";"#));
            let (edits, problems, remote) = check(function, &text);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(
                labels(&edits),
                [
                    edit(&format!("{function}.version"), "1.1"),
                    edit("fetchFromGitHub.hash", NEW_SRI),
                    edit(&format!("{function}.{key}"), NEW_SRI),
                ]
            );
            // The dependencies first: their source answers the second.
            assert_eq!(
                remote.asked(),
                [
                    dependencies("v1.1", "", kind),
                    HashRequest::Source(source("v1.1"))
                ]
            );
        }
    }

    #[test]
    fn an_empty_dependency_hash_is_filled_at_a_pinned_version() {
        let text = package("buildRustPackage", "cargoHash = \"\";")
            .replace("version = \"1.0\";", "version = \"1.0\"; # pin");
        let (edits, problems, remote) = check("buildRustPackage", &text);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            labels(&edits),
            [edit("buildRustPackage.cargoHash", NEW_SRI)]
        );
        assert_eq!(
            remote.asked(),
            [dependencies("v1.0", "", LockfileKind::Cargo)]
        );
    }

    #[test]
    fn the_lockfile_is_read_where_the_source_root_says() {
        for (attrs, dir) in [
            (r#"sourceRoot = "source/a/b";"#, "a/b"),
            (r#"sourceRoot = "${src.name}/a"; cargoRoot = "c";"#, "a/c"),
            (r#"sourceRoot = "source";"#, ""),
            ("sourceRoot = null; cargoPatches = [ ];", ""),
        ] {
            let text = package(
                "buildRustPackage",
                &format!(r#"cargoHash = "sha256-old"; {attrs}"#),
            );
            let (_, problems, remote) = check("buildRustPackage", &text);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(
                remote.asked()[0],
                dependencies("v1.1", dir, LockfileKind::Cargo),
                "{attrs}"
            );
        }
    }

    #[test]
    fn a_lockfile_nixpkgs_changes_first_is_a_problem() {
        for (function, attrs) in [
            (
                "buildRustPackage",
                r#"cargoHash = "sha256-old"; cargoPatches = [ ./a.patch ];"#,
            ),
            (
                "buildRustPackage",
                r#"cargoHash = "sha256-old"; sourceRoot = f src;"#,
            ),
            (
                "buildNpmPackage",
                r#"npmDepsHash = "sha256-old"; postPatch = "cp ${./l} package-lock.json";"#,
            ),
        ] {
            let (edits, problems, remote) = check(function, &package(function, attrs));
            assert!(edits.is_empty(), "{attrs}");
            assert!(
                matches!(&problems[..], [Problem::HashNotReproducible { .. }]),
                "{attrs}: {problems:?}"
            );
            assert_eq!(remote.asked(), []);
        }
    }

    #[test]
    fn the_lockfile_of_a_builtins_fetch_git_source_is_read_at_its_rev() {
        let package = |source_ref: &str| {
            format!(
                r#"buildRustPackage {{
  version = "1.0";
  src = builtins.fetchGit {{ url = "https://e.org/r"; {source_ref} }};
  cargoHash = "";
}}"#
            )
        };
        let (edits, problems, remote) = check(
            "buildRustPackage",
            &package(&format!("rev = \"{SHA}\"; # pin\n")),
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            labels(&edits),
            [edit("buildRustPackage.cargoHash", NEW_SRI)]
        );
        assert!(matches!(
            &remote.asked()[..],
            [HashRequest::Dependencies { src: SourceTree::Git(args), .. }]
                if args.rev == SHA && !args.fetch_submodules
        ));

        let (_, problems, _) = check("buildRustPackage", &package(r#"ref = "main";"#));
        assert!(matches!(
            &problems[..],
            [Problem::HashNotReproducible { url, .. }] if url == "the dependencies of https://e.org/r"
        ));
    }

    #[test]
    fn a_computed_key_may_be_the_hash() {
        let text = package("buildRustPackage", r#"${key} = "sha256-old";"#);
        let (edits, problems, _) = check("buildRustPackage", &text);
        assert!(edits.is_empty());
        assert!(matches!(&problems[..], [Problem::HashNotLiteral { .. }]));
    }

    #[test]
    fn a_change_that_needs_no_hash_is_no_problem() {
        for attrs in [
            // Built from a lockfile next to the expression.
            "cargoLock.lockFile = ./Cargo.lock;",
            "cargoLock.lockFile = ./Cargo.lock; ${key} = null;",
            // Only `env` can be meant.
            r#"cargoHash = "sha256-old"; env."A_${key}" = "1";"#,
            r#"env."A_${key}" = "1";"#,
            // `patches` are applied after the dependencies are fetched.
            r#"cargoHash = "sha256-old"; patches = [ ./a.patch ];"#,
        ] {
            let (edits, problems, _) =
                check("buildRustPackage", &package("buildRustPackage", attrs));
            assert!(problems.is_empty(), "{attrs}: {problems:?}");
            assert!(!edits.is_empty(), "{attrs}");
        }
    }
}
