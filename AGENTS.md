# AGENTS.md

## Commands

```bash
cargo fmt --all -- --check    # format check (must pass in CI)
cargo clippy --all-targets -- -D warnings  # lint (warnings are errors)
cargo test                     # all tests (unit + integration)
```

There is no separate typecheck or lint step — clippy covers it.

## Test suites

Unit tests live in `src/**/tests` modules. Integration tests live in `tests/rules/*.rs`.

Snapshot tests use [insta](https://insta.rs/) and are defined in `tests/snapshot/`. They run as a separate test binary (`--test snapshot`) with a custom harness (`libtest_mimic`) that registers each `.nix` file as an individual test case, giving per-file progress in `cargo test` output. See `docs/CONTRIBUTING_TESTS.md` for how to add new tests.

Several integration tests create temporary git repos using the `TestRepo` helper in `tests/rules/common/mod.rs`. It disables GPG signing to avoid hanging.

Network-dependent snapshot tests are automatically ignored when the `network-tests` feature is not enabled (via `libtest_mimic`'s `with_ignored_flag`). Other network-dependent unit/integration tests use `#[cfg_attr(not(feature = "network-tests"), ignore)]`. Running `cargo test` (default) skips them. To include network tests:

```bash
cargo test --features network-tests
```

To run only snapshot tests:

```bash
cargo test --features network-tests --test snapshot
```

To run only non-snapshot integration tests:

```bash
cargo test --test mod
```

Nix builds exclude network tests via `cargoTestFlags = [ "--no-default-features" ]` in `flake.nix`.

## Adding snapshot tests

1. Add a `.nix` file in `tests/snapshot/data/<category>/<test_name>.nix`
2. Verify the Nix expression evaluates correctly with nixpkgs:
   ```bash
   nix build -L --impure --expr '
   let
     wrapped = builtins.toFile "wrapped.nix" (
       "let pkgs = import <nixpkgs> {}; in\n"
       + builtins.readFile ./tests/snapshot/data/<category>/<test_name>.nix
     );
   in
     (import wrapped).src
   '
   ```
   Adjust the attribute path (`.src`, `.patch`, etc.) to match what the Nix file exports.
3. Run `cargo test --features network-tests --test snapshot` to generate the snapshot. New snapshots land in `tests/snapshot/snaps/<category>/<test_name>.snap`.
4. To update existing snapshots: `INSTA_UPDATE=always cargo test --features network-tests --test snapshot`.
5. Add `# redact: field1 field2 ...` on the first line to omit non-deterministic fields (e.g. `new`, `range`) from the snapshot.

## Architecture

Workspace with two crates. Edition 2024 (requires Rust ≥ 1.85).

- `nix-prefetch-git/` — pure-Rust reimplementation of the shell-based `nix-prefetch-git` from nixpkgs; clones a git repo, makes the checkout deterministic, and computes the NAR SHA-256 hash; exposes `PrefetchArgs`, `PrefetchResult`, `NarHash`, `prefetch()`, and `nar::hash_path()`

- `src/cli.rs` — clap CLI definition (`--check`, `--update`, `--interactive`, `--verbose`, `--jobs`, `--rules`); no `--format` — text diff output is the only format. `--rules` has no hand-written enum: its `value_parser` is a `clap::builder::PossibleValuesParser` built at runtime from `rules::rule_value_names()`, and its default is `rules::default_rule_ids()` — both derived from the `RULES` table (see below), so there's a single source of truth for what rules exist.
- `src/main.rs` — entry point; parallel check via rayon (via `nix_update_git::checker::check_file`), then a display/apply loop built on `nix_update_git::presentation::FileDiff`; registers rules via `nix_update_git::rules::build_registry(&cli.rules)`; binary-only modules: `interactive`, `patch`
- `src/checker.rs` (lib) — `FileResult` struct + `check_file()` (read → parse → run rules); moved out of the binary so both `main.rs` and the snapshot test harness can call it in-process
- `src/presentation/` (lib) — `diff.rs`: `FileDiff`/`Hunk`/`LineChange`, built from a `FileResult` via `FileDiff::from_result`, independent of which rule produced each change (rule name is kept on `Hunk` for `--verbose`/tests, not shown by default); `text.rs`: `render()`, a pure `FileDiff -> Option<String>` diff-style formatter (`None` when there's nothing to show)
- `src/interactive.rs` (binary) — hunk-level `[y,n,a,q,?]` prompt loop (same vocabulary as `git add -p`), used only when `--update --interactive` are both set; returns the accepted `Update`s per file
- `src/patch.rs` — `apply_updates()` does source-level text splicing with overlap detection
- `src/parser/ast.rs` — rnix wrapper; `NixFile`, `NixNode`, `TextRange`, `NixError`; `pure_string_content()` uses `rnix::ast::Str::normalized_parts()` for proper escape handling; `interpolated_string_content()` resolves simple interpolations from a variable map; `interpolated_var_affixes()` extracts prefix/suffix around a single target variable interpolation, resolving all other interpolations from a `vars` map; `has_pin_comment()` only checks immediate sibling tokens, not recursive children; `parse_attrs()` centralizes attr-set parsing with typed output (`ParsedAttrs`: strings, bools, ints, list_strings, list_ints, source_ranges, unknown_keys)
- `src/rules/mod.rs` — `RuleDescriptor` (`id`, `default_enabled`, `build: fn() -> Box<dyn UpdateRule>`) and the `RULES: &[RuleDescriptor]` table: the single place every rule (`flake`, `fetcher`, `mk-derivation`, and all derivation-builder rules) is registered. `build_registry(requested: &[String])` builds a `RuleRegistry` from it (`"all"` enables everything); `default_rule_ids()`/`rule_value_names()` feed `cli.rs`'s `--rules` default and validation. Adding a rule means adding one `RuleDescriptor` entry — no changes to `cli.rs` or `main.rs`.
- `src/rules/fetcher/` — split by concern (each file independently testable): `mod.rs` is just `FetcherRule` + its `UpdateRule` impl, dispatching to the others; `extract.rs` turns a `NODE_APPLY` into a `FetcherCall` (`try_extract_call`) and recognizes derivation-owned `src =` calls (`is_src_of_owned_call`, skips `OWNED_FUNC_NAMES`); `follow.rs` has `FollowSpec` (`Branch`/`Regex`/`Semver`) and resolves `# follow:` directives against real git data; `interpolate.rs` has `InterpolationSpec` (`allow`/`allow_all`/`allow_idents`/`vars_for_field`) and `parse_fetcher_attrset` (re-exported as `pub(crate)` from `mod.rs` since `derivation/extract.rs` uses it too); `dispatch.rs` has the three per-category check functions (`check_fetcher_call`, `check_fetchpatch_call`, `check_fetchtarball_call`) plus the follow/version-update decision logic specific to `check_fetcher_call`; `hashing.rs` resolves which rev to hash, dispatches to `tarball`/`git_fetch` via `pub(crate) dispatch_hash_strategy()` (also called by `derivation/hashing.rs`), and pushes `hash`/`sha256` updates via `pub(crate) push_hash_updates()` (also called by `derivation/resolve.rs`). `is_commit_hash`, `preferred_ref_key`, `resolve_ref_for_prefetch` stay directly in `mod.rs` as `pub(crate)` — the module's shared surface, used by `derivation/extract.rs` and `derivation/resolve.rs` too. `version_ref_key_and_value` lives there as well but is private (only `dispatch.rs` uses it).
- `src/rules/derivation/` — same idea: `core.rs` is just `DerivationRule` + its `UpdateRule` impl; `extract.rs` has `DerivationCall`/`SourceRefValue` and `try_extract_call(func_names, node)` (extraction, parameterized by the rule's configured function names rather than taking `&self`); `resolve.rs` has `check_derivation_call` (source-ref precedence `tag > rev > ref`, version comparison, decides what updates to emit) and its `extract_version_from_interpolated_ref` helper; `hashing.rs` delegates to `fetcher::hashing::dispatch_hash_strategy()` for the actual `tarball`/`git_fetch` dispatch, shared with the fetcher rule rather than duplicated. `derivation/mod.rs` also exports `OWNED_FUNC_NAMES` (canonical list of all nixpkgs derivation-wrapper function names that the fetcher rule should skip) and factory functions for each rule (`mk_derivation_rule`, `build_rust_package_rule`, etc.) — these are what `RULES` in `rules/mod.rs` calls into. Language-grouped rules accept multiple function names: `build-go-module` handles both `buildGoModule` and `buildGoPackage`; `build-python-package` handles both `buildPythonPackage` and `buildPythonApplication`; `build-haskell-package` handles both `buildHaskellPackage` and `mkHaskellPackage`.
- `src/forge/` (lib) — registry of git hosting forges. `mod.rs` defines the `Forge` trait (`id`, `nixpkgs_fn_name`, `git_url`, `display_target`, `archive_url`, `attr_spec`) plus `COMMON_GIT_ATTRS`, `compose_attr_spec()`, and the `FORGES: &[&dyn Forge]` registry; `github.rs`/`gitlab.rs`/`gitea.rs`/`forgejo.rs`/`codeberg.rs`/`sourcehut.rs`/`bitbucket.rs`/`repoorcz.rs`/`gitiles.rs` each implement `Forge` in one small file. `attr_spec()` is not a default trait method — each impl caches its own `static ATTR_SPEC: LazyLock<Vec<AttrSpec>> = LazyLock::new(|| compose_attr_spec(EXTRA_ATTRS))` and returns `&ATTR_SPEC`, so it stays a zero-allocation `&'static [AttrSpec]` lookup (composing it fresh on every call was a Phase 2 regression, fixed after review). `FlakeForge: Forge` (`flake_scheme`, `remote_url_for_flake`, `display_for_flake`) is a separate trait only GitHub/GitLab/SourceHut implement, registered in `FLAKE_FORGES: &[&dyn FlakeForge]` — kept separate from `Forge` itself so those methods are only callable on forges provably known to support the flake shorthand (no `unreachable!()` panic path for the six that don't). `FetcherKind`'s `PartialEq` compares `Forge`s by `id()` string, not object identity; `forge::tests` asserts `id()`/`nixpkgs_fn_name()`/`flake_scheme()` are each unique across the registry as the safety net for that. Adding a forge means adding one file + one line in `FORGES` (plus `FLAKE_FORGES` if it supports the flake shorthand) — `kind.rs`, `tarball.rs`, and `flake_input.rs` all dispatch through the traits generically and need no changes. `fetchgit`, `builtins.fetchGit`, `fetchpatch`, and `fetchTarball` are deliberately not forges (url-keyed or structurally unrelated; see module doc).
- `src/rules/fetcher/kind.rs` — `FetcherKind` enum: `Forge(&'static dyn Forge)` (wraps any registered forge) plus `FetchGit`/`BuiltinsFetchGit`/`FetchPatch`/`FetchTarball` (not forges). `PartialEq`/`Debug` are hand-written (compare/print by `Forge::id()`) since `&dyn Forge` doesn't derive them. `attr_spec()` returns `&'static [AttrSpec]`, delegating to `Forge::attr_spec()` for `Forge(_)` (each forge's own `LazyLock`-cached spec) or a module-level `LazyLock`/`const` spec for the other variants — no per-call composition or allocation. `HashStrategy` and the git-vs-tarball dispatch (`uses_fetchgit`/`uses_fetch_submodules`) stay in `FetcherKind` rather than the trait — they're uniform across every registered forge, not something individual forges vary.
- `src/rules/fetcher/tarball.rs` — `compute_hash()` dispatches to `Forge::archive_url()` for any `FetcherKind::Forge(_)`; no longer has its own per-forge match statement.
- `src/rules/fetcher/git_fetch.rs` — `compute_hash()` for git-based fetchers; builds `PrefetchArgs` from fetcher params and delegates to `nix_prefetch_git::prefetch`
- `src/rules/flake_input.rs` — the main rule; `FlakeUrl::Forge { forge, owner, repo }` handles any registered forge with a `flake_scheme()` (`github:`, `gitlab:`, `sourcehut:` today) via a loop over `forge::FORGES` rather than one match arm per scheme; `GitRemote`/`GitLocal` (for `git+https/ssh/file://`) are unrelated to forges and unchanged. Detects version updates via `git ls-remote`.
- `src/rules/fetcher/source_url.rs` — `SourcePlatform` (GitHub/GitLab/Gitea/SourceHut/Bitbucket) recognizes and rewrites commit/compare/archive **web URLs** for `# follow:` resolution on `fetchpatch`/`fetchTarball`. Deliberately *not* unified with `forge::Forge`: it has no owner/repo/domain attrs to key off, just URL path templates, so it doesn't fit the same trait without contorting it. Not part of the `FORGES` registry.
- `src/rules/traits.rs` — `UpdateRule` trait (with `matches` node-type filter and `check` per-node processing), `Update` struct (carries `TextRange` for in-place editing), `UpdateGroup` struct (groups atomically-committed updates; if hash computation fails, the entire group is discarded to avoid inconsistent state), `CheckResult` struct (return type of `check()` — carries update groups and warnings, no `Result` wrapper), `CheckWarning` enum (problems a rule skips past: hash prefetch, follow resolution, no matching branch or tag, invalid directives; `fails_run` marks the failed requests, hash prefetch and follow resolution, which make the run exit 1), `RuleRegistry` (single AST traversal dispatching each node to matching rules)
- `src/utils/version.rs` — version comparison (`VersionDetector`); `prefix()` extracts non-numeric prefix; `latest_matching()` filters candidates by prefix shape
- `src/utils/fetch.rs` — `GitFetcher` wraps `git ls-remote`; `get_latest_tag_matching()` accepts current version for shape-aware tag selection
- `src/utils/tarball.rs` — `TarballHasher` downloads + unpacks tarballs, then NAR-hashes the result via `nix_prefetch_git::nar::hash_path`

## Key design decisions

- `Update.range` is a `TextRange { start, end }` (byte offsets into source). Update mode replaces the node's source range directly — it does NOT re-serialize the AST.
- `UpdateGroup` groups related updates (e.g., rev + hash from the same fetcher call) that must be applied atomically. If hash computation fails (e.g., flaky network), the entire group is discarded rather than issuing a partial update (like bumping rev without updating hash), which would leave the file in an inconsistent state.
- `CheckResult` is the return type of `UpdateRule::check()`. It carries `groups: Vec<UpdateGroup>` (empty = no updates) and `warnings: Vec<CheckWarning>`. There is no `Result` wrapper — rule check methods never fail. All I/O errors are caught inside the method and converted to `CheckWarning` variants; the rule skips that particular update and continues. The caller (`main.rs`) prints them to stderr, failed requests (`CheckWarning::fails_run`) as `Error:` with exit status 1, the rest as `Warning:`; as with `nix flake update`, a run with any error writes no file. The snapshot harness fails a test on a failed request.
- `has_pin_comment()` checks only immediate `# pin` tokens on the node, not recursive descendants. A comment deep inside a nested attr set won't pin the parent input.
- `--check` and `--update` are mutually exclusive. The CLI exits with code 1 on parse errors or rule check errors.
- There is no `--format` flag or JSON output. `nix_update_git::presentation::render()` produces the only output format: a diff (`- old` / `+ new`) grouped by hunk, with the rule name shown only when `--verbose` is passed. Rule identity is never part of the default output; it exists on `Hunk` purely for `--verbose` and for the snapshot test harness, which calls `render()` with `verbose: true` to get the same information the old `--format json` output carried (rule/target/field/old/new).
- `GitLocal` URLs (from `git+file://`) do resolve via `git ls-remote` on the local path. Bare relative paths (`./`, `../`) are no longer parsed — only `git+` prefixed URLs are supported.
- Inline `?ref=` in URLs is supported (e.g., `github:owner/repo?ref=v1.0`). The ref is extracted from the URL and compared as a version; on update, the entire URL string is replaced.
- `ref` vs `rev` disambiguation in branch following: if `rev` key exists → update `rev`; if `ref` key exists and the call is `builtins.fetchGit` → update `ref`; otherwise default to `rev`. Documented in `handle_following` comments in `src/rules/fetcher/mod.rs`.
- The `tag` attribute is supported as a first-class update target: `tag` takes priority over `rev` in `handle_version_update`. When both `tag` and `rev` are present, `tag` is updated.
- Hash prefetching uses a dispatch strategy via `HashStrategy`: `Tarball` (GitHub, GitLab, Gitea, Forgejo, Codeberg, SourceHut, Bitbucket, Gitiles, RepoOrCz) uses pure Rust NAR hashing via `TarballHasher` + `hash_path()`; `Git` uses the built-in `nix-prefetch-git` crate; `None` skips hashing (builtins.fetchGit). No external `nix-prefetch-git` binary is required at runtime.
- Empty hash filling: when `hash` or `sha256` is an empty string, the fetcher attempts to compute and fill the hash, even for pinned calls. `# pin` only pins the version — it does not prevent empty hash filling. Non-empty hashes on pinned calls are left untouched.
- `# pin` skips `# follow:` resolution too, not just plain version updates: all three of `check_fetcher_call`/`check_fetchpatch_call`/`check_fetchtarball_call` gate their entire follow-or-version-update block behind `!call.pinned()`, consistent with the README's "`# pin` ... skips it entirely."
- `MkDerivationRule` uses source-ref precedence `tag > rev > ref` and can operate on version refs, commit-hash refs, empty refs, and `${version}`-interpolated refs (in `rec` attrsets). It may update `version` alone (interpolated ref), `version` + source ref, and/or hash fields depending on what changed. Fetcher attributes may reference `pname` and other pure string attributes from the `mkDerivation` attrset via bare idents (e.g. `repo = pname`) or string interpolation (e.g. `owner = "${pname}-org"`) when the attrset is `rec` or lambda-wrapped; these are resolved into concrete values for URL construction and hash computation. Multi-variable source refs like `rev = "${pname}-${version}"` are supported via `interpolated_var_affixes()`.
- `DerivationRule` is a generic rule parameterized by a rule name and a list of nixpkgs function names. Each derivation rule (`mk-derivation`, `build-rust-package`, `build-go-module`, etc.) is a `DerivationRule` instance created via factory functions in `src/rules/derivation/mod.rs`. Language-grouped rules accept multiple function names (e.g. `build-go-module` handles `buildGoModule` and `buildGoPackage`). Default-enabled rules: `fetcher`, `flake`, `mk-derivation`, `build-vim-plugin`. All other derivation rules are off by default because they may have additional dependencies (e.g. `cargoHash`, `vendorHash`) that this tool does not update. `build-vim-plugin` is default-enabled because it only needs the `src` hash (no extra dependency hashes).
- `OWNED_FUNC_NAMES` in `src/rules/derivation/mod.rs` lists all nixpkgs derivation-wrapper function names. The fetcher rule uses this list unconditionally via `is_src_of_owned_call` to skip `src =` attributes inside any of these functions, preventing conflicts with derivation rules regardless of whether a specific derivation rule is enabled.
- `--rules` flag configures which rules to enable, validated and defaulted from `rules::RULES` (see `src/rules/mod.rs` above) rather than a hand-written enum. `all` enables every rule.
- Fetcher attributes map to `nix_prefetch_git::PrefetchArgs` fields: `fetchSubmodules`/`submodules` → `fetch_submodules`, `deepClone` → `deep_clone`, `leaveDotGit` → `leave_dot_git`, `fetchLFS` → `fetch_lfs`, `branchName` → `branch_name`, `rootDir` → `root_dir`, `sparseCheckout` (list) → `sparse_checkout`.
- Version shape matching: `VersionDetector::latest_matching()` filters candidate tags to those sharing the same non-numeric prefix as the current version. This prevents cross-shape updates like `v2.41 → 2.6`. The prefix is extracted by `VersionDetector::prefix()` (everything before the first digit).
- Snapshot test redaction: test `.nix` files in `tests/snapshot/data/` support a `# redact: field1 field2 ...` directive on the first line. Listed fields are omitted from the snapshot output. This allows selective redaction of non-deterministic fields like `new` and `range`.
- Snapshot test disabling: test `.nix` files support a `# ignored` directive on the first line. Ignored tests are always skipped (even with `network-tests` enabled). Use this for tests that depend on flaky external services.
- Rule registry traversal: `RuleRegistry::check_all` performs a single AST traversal, dispatching each node to matching rules via the `matches` node-type filter. `FlakeInputRule` matches `NODE_ROOT` (needs whole-file scope to correlate `inputs.x.url` with `inputs.x.ref`). `FetcherRule` and all `DerivationRule` instances match `NODE_APPLY` (process individual function call nodes — no internal tree traversal needed).
