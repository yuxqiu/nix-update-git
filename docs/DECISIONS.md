# Decisions

## 2026-09-04 — Separate documentation by audience

Keep `README.md` focused on project value, installation, and first use. Put
exhaustive user-facing rule and pattern semantics in `docs/REFERENCE.md`, and
keep implementation architecture and testing workflows in their existing
developer documents.

## 2026-12-28 — A failed request fails the run

- What: `CheckWarning::fails_run` marks `FollowResolutionFailed` and `HashPrefetchFailed`; `main.rs` prints those as `Error:` and exits 1, and a run with any error (failed request, parse error) writes no file, as `nix flake update` leaves `flake.lock` untouched when one input fails (checked 2026-12-28: exit 1, lock byte-identical); the snapshot harness fails a test with the request's error. `FollowBranchNotFound`, `FollowRegexNoMatch`, `FollowSemverNoMatch` and `InvalidFollowDirective` stay warnings.
- Why: a failed request leaves a source unchecked, and as a warning with exit 0 it looked like "no update": Codeberg's HTTP 504 on 2026-12-28 made two network snapshot tests fail as an empty diff, and a script running the tool carried on.
- Evidence: new CLI test (`test_fetcher_unreachable_repository_fails_the_run`) failed with exit 0 before the change; after it, the offline suite passes and the network snapshot run names Codeberg's 504/503 and a truncated gitea download (passed on re-run).
- Rejected: splitting `CheckWarning` into separate error and warning types (every rule's call site changes for one classification); failing on no-match results too (those are answers from the forge, not failed requests).

## 2026-12-28 — 0.8.0: subcommands, and every problem is an error

Replaces "A failed request fails the run" above.

- What: the CLI is `check [PATHS]`, `update [PATHS] [--interactive]` and `completions <SHELL>`; `--rule` is repeatable and takes one value; `-c`, `-u`, `-v`, `-j` and `--rules` are gone with no aliases. Every `Problem` (renamed from `CheckWarning`; `fails_run` removed) is an error: no matching branch or tag, a bad `# follow:` (including an unknown kind or a missing value, which used to be skipped silently), a failed request, an unparsable file, overlapping edits. Exit 1 and `update` writes nothing. stdout is only the diff.
- Why: the owner asked to match `nix flake update` (all-or-nothing, non-zero on any failure) and for a cleaner interface. `--rules a b file.nix` swallowed the file; `-i` alone, `-c`, and a missing path exited 0; a follow directive with a typo did nothing.
- Evidence: `tests/cli/` covers each case; the owner approved the four design points on 2026-12-28 ("1-4 all sound good").
- Rejected: keeping no-match results as warnings (the owner chose every problem an error); compatibility aliases for the old flags (the only known caller is updated with the release).

## 2026-12-28 — The network is one `Remote` boundary; snapshot tests replay recorded answers

- What: `remote::Remote` (`refs`, `hash`) is the only way rules reach the network; `LiveRemote` answers each question once per run. The snapshot harness replays `<fixture>.remote.json`, recorded with `SNAPSHOT_REMOTE=record`. The `network-tests` cargo feature is gone; `cargo test` and the Nix build run the 108 snapshot tests offline.
- Why: snapshot tests used to need the network and were skipped by default and in the Nix build; outages (Codeberg 504) made CI fail for reasons outside the code. Repeated `git ls-remote` of one URL per file is now one call.
- Evidence: recording run 2026-12-28: 100/108 recorded live in 104 s; replay of those runs in 0.1 s. Codeberg and gitea.com outages left 6 fixtures to record later.
- Rejected: an HTTP-level recorder (git ls-remote and nix-prefetch-git are not HTTP calls the tool makes itself).

## 2026-12-28 — `source_url::SourcePlatform` stays separate from `forge::Forge` for now

- What: the web-URL rewriting for `fetchpatch`/`fetchTarball` follow (`source_url.rs`) is not folded into the `Forge` trait in 0.8.0.
- Why: it is internal, has no user-visible effect, and is ~1200 lines with its own tests; folding it needs per-forge URL templates on the trait. Deferred to keep 0.8.0 reviewable.
- Rejected for now: doing it in the same release.

## 2026-12-28 — Web URLs are part of `forge`; rules decide in plain code

Replaces "`source_url::SourcePlatform` stays separate from `forge::Forge` for now" above.

- What: `source_url.rs` is gone. `forge::WebForge: Forge` (`claims_web_url`, `parse_web_path`, `web_path`) is implemented by SourceHut, GitLab, Bitbucket, GitHub and Gitea and registered in `WEB_FORGES` in claim order; `forge::WebUrl` parses and rewrites commit, compare and archive URLs. Each rule is extract → decide (pure, from a description and hand-buildable `Refs`) → ask the `Remote`; `rules/plan.rs` holds the shared `Plan`/`Rehash`/`HashFields` (one home for writing `hash`/`sha256`/`outputHash`) and `refs()`. `fetchpatch` and `fetchTarball` share one path (`fetcher/url.rs`) that differs only in the hash request.
- Why: the owner asked for one URL system and decisions testable without I/O.
- Behaviour: a source's first problem ends that source (its other edits are no longer shown beside the problem); `Problem::FollowResolutionFailed` is `RefsUnavailable` ("could not list the refs of <url>"); new problems for cases that were silent or left the file inconsistent: `FollowUnrecognizedUrl`, `FollowWithoutRef`, `UrlListNotRewritable`, `PatchNotHashable` (only when the URL moves), `NothingToHash`, and a `sparseCheckout`/`excludes`/`includes` list with non-plain items.
- Evidence: the offline snapshot suite is unchanged (102 pass, 6 ignored, the 2 Codeberg fixtures with incomplete recordings fail as before); a unit test per new problem in `fetcher/git.rs`, `fetcher/url.rs`, `derivation/resolve.rs`.
- Kept: an empty `fetchpatch` hash that cannot be reproduced stays silent, as the `pinned_github_*_skip` fixtures expect.
- Rejected: per-forge URL templates on `Forge` itself (Gitiles, RepoOrCz, Forgejo and Codeberg have no web URL shapes of their own; a separate trait like `FlakeForge` keeps the methods off them).

## 2026-12-28 — A hash-changing attribute is an error only on the download path where nixpkgs uses it

- What: `fetcher/hashing.rs` decides the path first (a forge's archive unless an attribute of nixpkgs' `fetchZipDefaults` differs from its default, `postCheckout` included; else a checkout), then checks only that path's attributes: `postFetch` on both; `stripRoot`, `extension` for the archive; `postCheckout`, `fetchTags`, `nonConeMode` (default: whether `rootDir` is set) for the checkout. `fetchSubmodules` is passed explicitly (true for `fetchgit`, false for `fetchFrom*`).
- Why: an attribute nixpkgs ignores on the path taken does not change the hash, so failing on it fails the run for nothing; the owner agreed ("can continue").
- Evidence: nixpkgs `pkgs/build-support/fetchgithub/default.nix` (`fetchZipDefaults`, `useFetchZip`), `fetchgit/default.nix` (`fetchSubmodules ? true`, `postCheckout ? ""`, `postFetch ? ""`, `fetchTags ? false`, `nonConeMode ? null` → `rootDir != ""`), `fetchzip/default.nix` (`postFetch ? ""`, `stripRoot ? true`, `extension ? null`); unit tests in `hashing.rs`.
- Rejected: failing on any of them on either path (stricter, but errors on harmless settings).

## 2026-12-28 — An attribute the hash depends on that cannot be read is an error; each forge chooses archive or checkout by its own nixpkgs rule

- What: `ParsedAttrs::{string, bool, int, int_list, string_list}` return `Attr::{Unset, Literal, NotLiteral}`; every hash-deciding read uses them, so `inherit x;`, an expression in a spec'd non-string attribute (`fetchSubmodules = withSubs;`, `null`), or a list with a non-plain-string item is a loud error (`HashRequestUnbuildable` or `Unreproducible::NotLiteral`) instead of reading as unset or dropping the call. A literal of the wrong type stays a parse error. `Forge::checkout_selectors` holds each forge's nixpkgs rule for archive vs checkout. `fetchpatch { executable = true; }` is refused (fetchurl hashes it recursively). Problem output is sanitized like the diff.
- Why: round-5 reviews showed wrong hashes written silently: `inherit fetchSubmodules;` and `sparseCheckout = [ dir ]` took the archive path; GitLab `fetchLFS`, SourceHut `leaveDotGit` and Gitiles `rootDir` took a checkout nixpkgs never does; `executable = true` was hashed flat (a real `nix-build` of the recorded hash failed with a mismatch).
- Evidence: nixpkgs `fetchgitlab/default.nix` (`useFetchGit`), `fetchbitbucket/default.nix` (`useFetchGit`), `fetchsourcehut/default.nix` (`fetcher = if fetchSubmodules then vc else "zip"`), `fetchgitiles`/`fetchrepoorcz` (fetchzip only), `fetchgitea` → `fetchFromGitHub`, `fetchFromForgejo = fetchFromGitea`, `fetchurl/default.nix:354` (`outputHashMode`); unit tests in `parser/tests.rs`, `hashing.rs`, `url.rs`; CLI test for sanitized errors.
- Open: rayon now uses one thread per CPU where 0.7.1's `--jobs` defaulted to 4; left for the owner.

## 2026-12-28 — One value reader; only identity attributes may make a call "not ours"

Replaces the parse rule in "An attribute the hash depends on that cannot be read is an error…" above.

- What: `parse_attrs` never fails. It reads each attribute as its spec'd type; `null` is unset; anything else is only in `defined`, and the accessors (`Result<Option<T>, NotLiteral>`) report it. A call is skipped only when an identity attribute (`FetcherKind::identity_keys`) is unreadable; any other unreadable attribute the hash depends on is `Unreproducible::NotLiteral`. `CheckoutRule` (per forge) holds the checkout selectors and the `leaveDotGit` passed to `fetchgit` (GitLab, Bitbucket: `false`). GitLab reads `group` and `protocol`.
- Why: round 6 showed the rule depended on the Nix type (`rootDir = x;` dropped the call silently, `deepClone = x;` failed loudly), `inherit domain;` fell back to gitlab.com, GitLab/Bitbucket `deepClone` hashes kept `.git` where nixpkgs drops it, and `group` was ignored (wrong project).
- Evidence: nixpkgs `fetchgitlab/default.nix` (`leaveDotGit ? false`, `group ? null`, `protocol ? "https"`, `slug`), `fetchbitbucket/default.nix` (`leaveDotGit ? false`), `fetchgithub/default.nix` (`fetchZipNullableArgs`); unit and offline CLI probes.
- Accepted: SourceHut's archive path refuses a `postFetch` that nixpkgs overrides (loud, never a wrong hash).
- Open (owner): the attribute tables are denylists; an allowlist (unknown attribute → error) would turn a forgotten attribute into an error instead of a possible wrong hash.

## 2026-12-28 — One attribute map; `null` per fetcher; archive URLs as nixpkgs builds them; non-cone sparse checkout reproduced

Replaces the parse and `null` rules of "One value reader; only identity attributes may make a call "not ours"" above, and the round-7 non-cone refusal.

- What: `ParsedAttrs` is one map key → `Attr` (`Str` with `StrOrigin::{Written(range), Variable}`, `Bool`, `Int(usize)`, `List`, `Null`, `Template`, `Expression`) plus `computed_key`; the attribute type tables (`AttrSpec`, `COMMON_GIT_ATTRS`, per-forge specs) are gone. One pass resolves variables (`parser::Scope`); version variables only in ref attributes. `null` is unreadable (`AttrError::Null`) except for each fetcher's `nullable_keys`, from its nixpkgs `? null` arguments. `needs_evaluation` checks `computed_key` itself. The `Forge` trait is `location_keys`, `nullable_keys`, `git_url`, `archive_url(git_url, ArchiveRev)`, `download_rule` (an enum `Archive { strip_root } | ArchiveUnless { selectors, leave_dot_git }`); display is `git_url` without the scheme (GitHub with `githubBase` now shows its host). `HashRequestUnbuildable` is gone (unreachable). Archive URLs follow nixpkgs: `refs/tags/<tag>` for GitHub/Gitea family, GitLab's API archive with escaped slug and ref, Bitbucket's URL-escaped tag. The bundled crate passes `--no-cone`; `checkout_args` gives `sparseCheckout = [ rootDir ]` and `nonConeMode = rootDir != ""` as `fetchgit` does and refuses what `fetchgit` asserts against. `fetchzip`'s `stripRoot` needs exactly one top-level entry. `HashRequest::Tarball.strip_root` is always serialized (no serde default). Unknown attributes stay tolerated (owner, 2026-12-28); parallelism stays one worker per CPU (owner agreed).
- Why: round-8 reviews: `null` treated as the default where nixpkgs does not (`fetchSubmodules = null` in `fetchgit`, GitHub selectors, `stripRoot = null`); a multi-entry archive silently unstripped; three predicates for "which ref attribute"; illegal `ParsedAttrs` states kept by hand; owner asked for the structural cleanups now.
- Evidence: nixpkgs `fetchgit`, `fetchgithub` (`fetchZipNullableArgs`, `getRevWithTag` on the zip path), `fetchgitlab` (`escapedSlug`, `escapedRevWithTag`, API URL), `fetchbitbucket` (`escapeURL` tag), `fetchsourcehut` (`rev'`), `fetchgitiles` (`realrev`), `fetchzip` (single-entry check), `fetchurl` (`outputHashAlgo ? ""`, `netrcPhase ? null`), `fetchpatch`; all 53 changed recordings re-recorded from the network with every hash identical (GitHub tag URLs, GitLab API archive, non-cone `rootDir` checkout included); suffixes checked against github.com/gitlab.com and GitLab's repository API docs (`.tar.xz`, `.mbox` dropped: no source).
- Rejected: an allowlist of attributes (owner chose to tolerate unknown ones).

## 2026-12-28 — A location that cannot be read is an error; what a forge gives `fetchgit` is per forge

What: `Forge::git_url` and `UrlFetcher::url` return `Result<_, LocationError>`;
a missing or wrong-typed `owner`/`repo`/`url`, or SourceHut `vc` other than
`"git"`, is `Problem::LocationUnreadable` (calls whose location needs
evaluation are still skipped by `needs_evaluation`). `DownloadRule::ArchiveUnless`
carries `UnsetCheckoutArgs` (GitLab gives `leaveDotGit = false` and
`sparseCheckout = [ ]`, Bitbucket `leaveDotGit = false`, GitHub family
nothing). A `null` `leaveDotGit` is `fetchgit`'s default on every forge.
Git fetchers write `outputHash`; `sha1`/`sha512` block a needed hash.
`extraPostFetch` (archive), `preFetch` and `gitConfigFile` (checkout) are
refused. GitLab's archive URL is rebuilt from the attributes (`domain`
verbatim). `builtins.fetchGit` has no `tag`. Only `.tar.gz` archive URLs are
recognized. `Forge::id` is gone. The crate hashes a `rootDir` symlink
itself.

Why: round-9 reviews; each checked against nixpkgs
(`fetchgitlab`: `sparseCheckout ? [ ]`, `inherit sparseCheckout`;
`fetchbitbucket`: `optionalAttrs (leaveDotGit != null)` plus `passthruAttrs`;
`fetchgit`: `outputHash ? lib.fakeHash`, `preFetch`, `gitConfigFile`;
`fetchzip`: `extraPostFetch`; `fetchurl`: `sha1`, `sha512`;
`fetchsourcehut`: hg zip `postFetch`; `fetchgitlab` line 127 domain
verbatim; `nix-prefetch-git`: `mv "$tmpClone/$rootDir" "$out"`), and
`nix eval` for `builtins.fetchGit { tag; }` ("input attribute 'tag' not
supported by scheme 'git'"). The silent skip on a missing location
contradicted "every problem is an error".

Rejected: adding zip/bz2 decoders (no caller needs them; the forges all
serve `.tar.gz`); a structured `RepoUrl` returned by `git_url` (only GitLab
needs the parts, so its archive URL reads them from the attributes through
the same `Location::of`); an allowlist of known attributes (the owner
chose to tolerate unknown ones).

Left as is: calls nixpkgs refuses at evaluation (forge `tag` with `rev`,
`fetchFromRepoOrCz` with `tag`, `fetchpatch` with both `excludes` and
`includes`) still get a hash; Nix then fails loudly. A ref attribute of
another type (`tag = 5;`) reads as no ref.

## 2026-12-28 — A forge call that fetches no git repository is not read; hashes this tool does not compute are refused in one place

- What: `Forge::fetches_git` (SourceHut `vc != "git"`, which nixpkgs fetches with `fetchhg`) makes `read_source` return `None`, like a call of an unknown fetcher; `SourceError` is gone (`Problem::SourceUnreadable` carries an `AttrError`). `HashFields` refuses `sha1`/`sha512`, an `outputHashAlgo` other than null/`""`/`"sha256"` (fetchgit writes `algo:hash`; fetchurl hashes with it) and `builtins.fetchGit`'s `narHash` (Nix checks it: "NAR hash mismatch in input", checked with `nix eval`), as `Problem::HashNotComputed`; `fetchpatch`'s own copies of those checks were removed.
- Why: round-10 review. An hg SourceHut call is valid nixpkgs code that is not a git source, and erroring on it blocked every run of a file holding one. The algorithm checks lived twice and missed git fetchers and `narHash`.
- Also: the crate's `.git` cleanup no longer follows symlinks (`DirEntry::file_type`), as nixpkgs' `find` does not; a committed symlink to a directory outside the clone let it delete or rewrite another repository's `.git` (since before 0.7.1). A `rootDir` GNU `mv` cannot move (last component `.`: "Device or resource busy"; symlink with trailing `/`: "Not a directory", checked with coreutils 9.12) is `RootDirNotMovable`.
- Rejected: an error for hg calls (blocks runs for no fixable reason); rehashing `narHash` (needs Nix's exportIgnore/submodule semantics).

## 2026-12-28 — Round 11: forge archive overrides; `outputHashAlgo` only next to `outputHash`; one git-call home

- What: `Forge::archive_overrides` lists attributes a forge's fetcher replaces before downloading the archive (`extension` for GitHub and the Gitea family: `fetchgithub/default.nix` sets `extension = "tar.gz"` after the call's attributes; `postFetch` for SourceHut: its `zip` case sets it after them). `outputHashAlgo` is refused only when `outputHash` is set (`lib/fetchers.nix` `normalizeHash` drops it next to `hash`/`sha256`; checked with `nix-instantiate`: `outputHashAlgo = null` for `fetchgit { hash; outputHashAlgo = "sha512"; }`). `Source` was split into `GitCall`/`UrlCall`; `GitCall::ref_edit`/`plan` serve both the fetcher and derivation rules; `ref_key` is gone. `ParsedAttrs` keeps `null` and takes its nullable keys at parse time.
- Rejected for now: moving `HashFields` out of `plan.rs` (`Plan` would still import it; no rule gets a better home), and `deep_clone`/`fetch_lfs` as plain `bool` (re-keys every `.remote.json` recording for no behaviour change).

## 2026-12-29 — Round 12: `builtins.fetchGit` `ref` never moves; deferred null and taste items

What: a `ref` of `builtins.fetchGit` is left alone by follow and latest;
follow writes the branch head only into `rev`. SourceHut owners are used as
written. Download facts (strip root, archive overrides, checkout rule) live
in one `DownloadRule` per forge; `MovingSrc::of` is the one moving-src test;
call readers parse their own argument; `prefetch` is split into its steps.

Why / evidence: Nix 2.35.6 over `git://` (local git daemon): a sha or a bare
tag in `ref` fails "Failed to fetch git repository"; `refs/tags/v1.0` and a
branch name work. Over `file://` everything works, so file tests hide this.

Deferred:
- `sparseCheckout = null` on GitLab/Bitbucket is refused although nixpkgs
  checks out with fetchgit's default. Null means something different per
  forge and attribute (GitHub null = default/archive, GitLab/Bitbucket null
  forces a checkout, GitLab `leaveDotGit = null` is an eval error); the
  tool fails loudly, per the null decision above. Revisit together with a
  reader that tells absent, null and a value apart (removing `is_null`).
- `outputHash = ""` next to a real hash with `outputHashAlgo = "sha512"` is
  refused needlessly: contrived, not fixed.
- Taste items not done: `HashFields` private to plan.rs; `Placement`
  src policy; `UrlCall::plan` symmetry with `GitCall::plan`; splitting
  parser/ast.rs (836 lines) into parser/attrs.rs.

## 2026-12-29 — Round 13: git runs isolated from the caller's environment; deep clones resolve names

What: `git_command` removes the variables of `git rev-parse
--local-env-vars` (git 2.56.1), `GIT_CONFIG_GLOBAL`, `XDG_CONFIG_HOME`,
`GIT_DEFAULT_HASH` and `GIT_DEFAULT_REF_FORMAT`. A deep clone, and the
full-fetch fallback, end with `FETCH_HEAD` of a fetch naming `rev`, unless
`rev` is lowercase hex (already local after a full fetch). `.git` cleanup
propagates every git failure; a `.git` file without `gitdir: ` is an error.
`builtins.fetchGit` in `hash_request` is `HashNotComputed`, not a panic.

Why / evidence: with `core.autocrlf = true` via `XDG_CONFIG_HOME`,
`GIT_CONFIG_GLOBAL` or `GIT_CONFIG_COUNT`, 0.7.1 and the branch wrote a
wrong hash with exit 0; `GIT_DIR` from a hook made it add a remote, set
`user.name = nix-prefetch-git` and switch branches in the caller's repo
(both reproduced by the reviewer; `nix-prefetch-git/tests/inherited_env.rs`
fails without the fix). `GIT_DEFAULT_REF_FORMAT=reftable` makes `git init`
create a reftable repo (checked). Deep clone with `leaveDotGit = false` of
`v1.0`, `refs/tags/v1.0`, `refs/heads/main`, `HEAD` failed; a 28-case
comparison against nixpkgs' script (`--builder`, file:// repo; tags,
annotated tag, refs/, HEAD, commit × default/leaveDotGit/deepClone/both) is
now all identical. The fallback now fetches `--tags` as nixpkgs' does.

Rejected: `env_clear` (drops proxy and CA variables git needs for HTTPS).

Deferred (quality, no behaviour change): web URLs as a template of parts
instead of `parse_web_path` + `web_path` (M1, removes `WebShape` and an
`unreachable!` in bitbucket.rs); `FollowUnsupported { on: String }` as an
enum; `Hunk`'s parallel vectors; one percent-encoder for GitLab and
Bitbucket; `OwningDerivation::of` reading the global function table;
`derivation/core.rs` naming; `crate::patch` vs `utils::patch`;
`ensure_tilde` into sourcehut.rs; the repeated policy shape (L8);
`NixFile::source` unused (predates the branch). Local DESIGN.md describes
the 0.7 design and needs rewriting or deleting.

## 2026-12-29 — Round 14: a rev is read as `clone_user_rev` reads it; git runs exactly as nixpkgs' builder runs it, for refs too

What: `UserRev::of` reads `rev` as nixpkgs' `clone_user_rev`: empty or
`HEAD` and `refs/…` are refs, lowercase hex a commit, any other name
`refs/tags/<rev>`. A bare branch name (`rev = "main"`, `tag = "feature"`)
now fails, as it does in nixpkgs. `FirstFetch` (Shallow / HistoryOfRev /
Everything) is the first fetch; any failure falls back to `fetch --tags
origin`, as `checkout_hash` does (fixes a deep clone of an abbreviated
commit). `git_command` also removes `GIT_TEMPLATE_DIR`, sets
`GIT_ATTR_NOSYSTEM` and nixpkgs' `maintenance.auto=false`, `gc.auto=0`,
`gc.autoDetach=false` (`GIT_CONFIG_COUNT`), and is exported: the tool's
`git ls-remote` runs through it in an empty HOME, so refs and hashes see
the same (no) configuration. `builtins.fetchGit` in `hash_request` is an
`unreachable!` again, pinned by two tests in `git.rs` (the round-13
`HashNotComputed` arm duplicated the `uncomputed_hash_keys` rule and would
have masked a reordering of `Plan::new`). `Error::FetchHead` removed.

Evidence: reviewer reproduced a different hash with `GIT_TEMPLATE_DIR`
(template `config` with autocrlf, or a `post-checkout` hook); nixpkgs'
builder sees only `impureEnvVars` (fetchgit/default.nix). nixpkgs' script
with `--rev main` fails "Unable to checkout refs/tags/main". Comparison
against the script, 9 revs (incl. abbreviated commit and bare `main`) × 4
modes: 32 identical, 4 fail on both sides.

Rejected: ls-remote honouring user config (`insteadOf`, credential
helpers): the checkout cannot use them, so refs found through them would
give a hash request that fails or differs.

Deferred: none new.

## 2026-12-29 — Round 15: `ls-remote` keeps the user's git config, outside any repository (replaces round 14's isolated `ls-remote`)

What: `git ls-remote` runs with the user's git configuration (HOME,
`insteadOf`, credential helpers, `~/.netrc`, system config) but in an
empty directory with `LOCAL_GIT_ENV` (`git rev-parse --local-env-vars`)
removed and `GIT_TERMINAL_PROMPT=0`. Only the checkout is isolated
(`git_command`: `LOCAL_GIT_ENV` + `USER_GIT_ENV` removed, empty HOME).
`default-members` covers the bundled crate in `cargo test`/clippy/CI/Nix.

Why / evidence: flake inputs and `builtins.fetchGit` follow list refs and
are never hashed by the crate; Nix fetches them with the user's git config
(reviewer: `nix flake metadata` resolved a private URL through `insteadOf`;
round 14's isolated `ls-remote` failed the run, 0.7.1 worked). Rechecked:
with an `insteadOf` HOME, `check` on `git+https://private.example/repo?ref=v1.0`
proposes v1.1; with an empty HOME it fails "could not list the refs".

Rejected: per-rule environments (isolated listing only for sources that
feed a `HashRequest::Git`): refs found through `insteadOf` for such a
source give a checkout that fails loudly, which is acceptable; one rule is
simpler. Round 14's "Rejected: ls-remote honouring user config" is
replaced by this entry.

Deferred: `tag` on the checkout path is passed bare and reread by
`UserRev::of` (a hex-only tag becomes a commit name; git resolves it to the
tag, differential SAME), instead of `refs/tags/<tag>` like nixpkgs'
`getRevWithTag` (needs re-recording tag checkout answers; SourceHut passes
the tag bare in nixpkgs); `is_commit_hash` accepts uppercase where
`UserRev` does not (both end in a failure, as nixpkgs); a flake input
`?ref=refs/tags/v1.0` is not moved (not version-shaped; as in 0.7.1); the
crate does not link `$NETRC` into its temp HOME as the script does
(harmless for the builder).

## 2026-12-29 — Round 16: flake shorthands listed where Nix fetches them; fetchTarball unpacked as Nix does; writes recheck the file

What:
- Flake `github:`/`gitlab:`/`sourcehut:` shorthands are listed on their
  `?host=` host with owner and repo percent-decoded (`FlakeForge::
  remote_url_for_flake(host, owner, repo)`). Checked: `builtins.parseFlakeRef`
  gives `host` for all three and `owner = "veloren/dev"` for `%2F`.
- Only the top-level attribute set's `inputs` are flake inputs.
- `HashRequest::Tarball { root: TarballRoot }` replaces `strip_root: bool`:
  `Kept`/`Stripped` for fetchzip, `StrippedIfOneDirectory` for
  `builtins.fetchTarball` (checked with Nix 2.35: one dir stripped, one
  file or several entries kept). 36 recorded answers relabelled; the
  snapshot harness keys by request, so a wrong label fails.
- `ls-remote` sets `GIT_CEILING_DIRECTORIES` (reviewer's TMPDIR-in-repo
  repro now fails to resolve instead of following the repo's insteadOf).
- `FileDiff` sanitizes path and field at construction; one `render_changes`.
- `write_files` reopens read+write, compares size (metadata) and bytes
  with what was checked, then rewinds, truncates and writes; a file edited
  during the run stops every write.
- `RefsUnavailable` suggests `# pin` (catch-all Gitea web URLs on hosts
  that are no forge).
- Test git helpers remove `LOCAL_GIT_ENV`; `is_rec_attr_set` from the
  syntax tree; one `fixed_template`; `DotGit::File` doc states git refuses
  a `.git` tree entry (checked: "invalid path '.git'").

Not done: `Refs::all` stays (the snapshot recorder uses it; the review
missed that). `Mode` methods and `check_all` tuple (taste).

## 2026-12-29 — Round 17: fetchTarball root judged without following links; flake inputs only in an attribute-set file; hard links read once

What (03c52b6):
- `content_dir` judges each entry by `DirEntry::file_type()` (no follow):
  a lone symlink to a directory is kept by `builtins.fetchTarball` (Nix
  strips only a real directory) and is the output for fetchzip's
  `stripRoot` (`mv` moves the link). Test added. `archive_root` returns a
  `TarballRoot` directly.
- `find_root_attr_set` reads only the root expression (Nix requires
  `flake.nix` to be an attribute set); a `let` or function file had its
  first nested attrset read as a flake. Test added.
- `FlakeForge` is data (`flake_default_host`, `flake_owner` with
  SourceHut's tilde); `FlakeUrl::remote_url` builds the URL once and
  percent-decodes `host` too (Nix decodes query values). Test added.
- `collect_files` dedupes by (dev, ino): a hard link was checked and
  written twice ("Updated 2 file(s)", and the second write would fail the
  recheck after the first had written). Test fails without the fix.
- Misplaced `written_ref` doc moved; AGENTS.md presentation line and the
  REFERENCE fetchTarball paragraph placement fixed.

Deferred (taste, low): PendingWrite struct for the write recheck, pub
`FileDiff` fields, one test git helper, `GIT_CEILING` `expect`,
`display_target` match shape.

## 2026-12-29 — Round 18: SourceHut flake owner as written; own NAR encoder; LFS filters before the clone

What (45545c5):
- SourceHut flake shorthand: owner used as written. Checked Nix
  `src/libfetchers/github.cc:592` (`https://%s/%s/%s` with
  `getStrAttr(owner)`). Replaces round 17's `flake_owner` tilde. The
  `FlakeForge` trait, its impls, `FLAKE_FORGES` in forge/ and
  `ensure_tilde` are gone; `flake_input.rs` holds a scheme/default-host
  table.
- `flake_attr_set` unwraps parentheses (reviewer ran Nix 2.35.6:
  `({ ... })` is a valid flake, `let` is refused).
- NAR: own encoder in `nar.rs` (Nix `archive.cc` dumpPath, `serialise.cc`
  strings); nix-nar dropped because it uses `is_executable` (any x bit)
  while Nix uses `S_IXUSR` (`posix-source-accessor.cc:53`). Tests pin
  `nix hash path` (2.35.6) of a mixed tree and of 0700/0654 files.
  Rejected: chmod-normalising the unpacked tarball (leaves `hash_path`'s
  promise false, works around a dependency bug).
- fetchLFS: `git lfs install --skip-repo` in the temp home before the
  clone, as nixpkgs' `clone_user_rev` does; `lfs pull` removed. Verified
  on a superproject with an LFS submodule: nixpkgs script and the fixed
  crate both `sha256-oukeu…`, the old crate `sha256-wVfn…` (pointers).
  No automated test: local submodules need `protocol.file.allow`, which
  the crate's isolation (rightly) does not take from the environment.
- Submodule update retried without `--depth 1` when the shallow one fails
  (nixpkgs `init_submodules`).
- fetchzip `stripRoot` with a lone symlink is an error (`[ -f ]` follows
  it to the sandbox). `hashed_path` rename.
- git-lfs on the wrapper's PATH.

Not done: lossy percent-decoding of a flake URL (`%FF`): the ls-remote
that follows fails and names the URL; nothing is written.

Incident: running nixpkgs' nix-prefetch-git for the comparison
inside another repository added `[lfs] repositoryformatversion = 0` to its
.git/config (its `git lfs install` runs in cwd); removed with
`git config --local --remove-section lfs`. Run it from an empty dir with
a temp HOME and GIT_CEILING_DIRECTORIES.

## 2026-12-29 — Round 19: parentheses unwrapped in one place

What (976d039):
- `NixNode::without_parens`, applied by `attr_value()` and the
  apply-argument getters (`applied_argument` = second child of the
  apply). Replaces round 18's two per-site loops (flake root, `src_call`);
  forms like `inputs.a.url = ("…")`, `inputs = ({ … })`,
  `fetchFromGitHub ({ … })`, `f ((x: { … }))` were silently skipped.
- `runtimeDepsFor` (git, git-lfs) shared by package and dev shell.
- nar.rs: `flat_hash` through `digest_to_nar_hash`; five tests that a
  wrong encoder would pass removed (the `nix hash path`-pinned ones stay).
- README names git-lfs; REFERENCE names the lone-symlink stripRoot error.
- Bug reviewer: no bugs; verified NAR encoder, LFS (file:// LFS server),
  submodule retry (dumb HTTP) and flake table against nixpkgs/Nix.

Open for the owner: a stable semver tag moves to a newer pre-release
(`v1.0.0` → `v2.0.0-alpha`), pinned by `version.rs`
`test_look_similar_stable_vs_prerelease`; same in 0.7.1.
Deferred: `NarHash` name for flat hashes, unused utils re-exports,
sparse-checkout stderr (pre-existing).

## 2026-12-29 — Round 20: comments in parentheses; typed-AST getters

What (1f4788e), both reviewers reporting the same bug:
- `find_comment` reads the node and each enclosing `NODE_PAREN`: a
  `( # pin` before a value round 19 now reads inside parentheses was
  ignored, so the source moved. Flake `inputs.a.url` / `inputs.a = "…"`
  forms now record their value node for policy too (as the set form did).
  Three tests fail with the paren lookup disabled.
- Getters on rnix's typed AST: `attr_value` (`AttrpathValue::value`,
  `VALUE_KINDS` gone), `applied_argument`/`apply_function_name`
  (`Apply::argument`/`lambda`; `(fetchgit) { }` read, `g x fetchgit` no
  longer names its argument), `without_parens` (`Paren::expr` with an
  `expect`: parse errors are refused at parse).
- `apply_argument_set -> ArgumentSet { attr_set, lambda_param }` replaces
  `apply_argument_attrset` + `apply_lambda_param`; `MovingSrc` carries the
  parameter.
- List items read inside parentheses; NAR test pins nix32.

Still open (pre-existing): a comment in the parentheses around a
derivation's lambda (`mkDerivation ( # pin` + `finalAttrs: {…})`) is not
read — the set's parent is the lambda, not the parentheses.

## 2026-12-29 — Stable tags skip pre-releases (owner's decision); round 21

What (f742399):
- Owner chose: a stable semantic version moves only to newer stable tags;
  a pre-release moves to any newer tag. Only semver pre-release parts
  (`-rc.1`, semver.org §9) count; other shapes would be a guess.
  Replaces 0.7.1's behaviour (`v1.0.0` → `v2.0.0-alpha`), which
  `test_look_similar_stable_vs_prerelease` pinned. Release-note item.
  Re-recorded fetchtarball/bitbucket_archive_version_update (8.1.3 now
  moves to 9.0.2, not 9.1.0-m002).
- `variable_path()` on rnix `Select`: `a.b or c` named `a.c` (wrong
  fetcher for `(pkgs.fetchgit or fetchFromGitHub) { }`, a wrong variable
  read as a literal); quoted segments dropped. Hand `collect_*` scans
  gone. `attr_name` is the one segment reader (attr paths, inherit).
- `inherit "rev";` sets `rev` (was unset, so a fetcher default applied).
- Pattern lambda `{ ... }@fa:` gives `fa` as the parameter.
- Flake: only `url`/`ref` values give an input its policy (round 20 took
  comments from `inputs.NAME.inputs = { ... }`).

Deferred (taste): one entry iterator for attribute sets (four walks);
interpolation `${...}` readers resolve by text (unresolved forms fail
loudly); `Root::expr`, `Literal::kind`.

## 2026-12-29 — Round 22: pre-releases of every shape; function names by last segment

What (377565d):
- The round-21 rule covered only semver (`Ideal`). `versions` 7 parses
  `v2.0-rc1` / `1.2.4.0-rc1` as `General { release: Some(..) }`, so a
  stable `v1.0` still moved to `v2.0-rc1`, and since the crate orders
  `Some(release)` after `None` (its `release` doubles as a package
  revision, `1.2-2`; version.rs `impl Ord for Version`), `v2.0-rc1` moved
  to `rc2`, never to `v2.0`. Now: a General release part starting with an
  `Alphanum` chunk is a pre-release and orders before the bare version; a
  numeric one stays a revision. Replaces the round-21 note that other
  shapes are never pre-releases (shapes the crate does not split, like
  `v2.0rc1`, still are not).
- `newer_matching` holds the whole selection rule (shape, pre-release,
  strictly newer); `Refs::newer_tag` only lists tag names.
- Regression from round 21 (bug reviewer, ran v0.7.1 vs HEAD):
  `(import <nixpkgs> { }).fetchgit` and `legacyPackages.${system}.fetchgit`
  were no longer recognized. `apply_function_short_name` reads the last
  static segment of the called select (not `or`); `variable_path` stays
  strict for values and returns segments, so `pkgs."stdenv.mkDerivation"`
  keeps its quoted name whole.
- `read_value` sends bare names through `variable_path`; REFERENCE says
  where `# follow:` applies.

## 2026-12-29 — Round 23: pre-release markers from PEP 440 and Maven

What (c490ae2), both reviewers on the same point:
- Round 22 counted any `Alphanum` first release chunk as a pre-release;
  the crate's `Alphanum` is any run with a letter, so `1.2-2ubuntu1`,
  `-p1`, `-lts`, `-final` were skipped by stable refs and ordered before
  their release (bug reviewer: v0.7.1 moved `9.1` to `9.2-p1`, HEAD to
  `9.2`). Now a pre-release only when the chunk's leading letters are a
  `PRERELEASE_MARKERS` word: PEP 440 pre-release spellings
  (`alpha|a|beta|b|preview|pre|c|rc`, checked on peps.python.org) and
  Maven `ComparableVersion` qualifiers before a release (`alpha`, `beta`,
  `milestone`, `rc`/`cr`, `snapshot`; `a`/`b`/`m` + digit; checked in
  apache/maven `ComparableVersion.java:308-337`). Replaces round 22's
  "starts with a word". Rejected: "any word" (misreads stable suffixes).
- General versions compared in one chain (epoch, chunks, pre-release,
  release), so "same version" is the crate's own.
- `variable_path` back to `Option<String>` (the segment vector reached no
  caller); `apply_function_name` `#[cfg(test)]`.
- Bug reviewer: whole-repo `check` over a real NixOS configuration gives the same
  diff as v0.7.1; hashes match nixpkgs for plain/leaveDotGit/deepClone.

## Round 24 (2026-12-29)

- Pre-release polarity flipped by the user's choice (option A): a general
  version's `-part` is a release only when it starts with a digit or a
  `RELEASE_WORDS` word (Maven `ComparableVersion.java:310-319`: `ga`,
  `final`, `release` alias the release, `sp` orders after it); any other
  word is a pre-release. Replaces round 23's `PRERELEASE_MARKERS`
  deny-list. Why: an unknown word (`-nightly`, `-arm64`) beat the bare
  version and moved stable refs to it (quality reviewer; v0.7.1 did the
  same). Maven itself orders unknown words after a release; we deviate
  on purpose to fail safe. Cost: `-p1`, `-lts` tags are skipped by
  stable refs. Rejected: B, the marker deny-list (round 23).
- General pre-releases compare ignoring case (`RC1` after `beta2`); semver
  pre-release parts keep semver's ASCII order (semver.org §11).
- AGENTS.md: `apply_function_name` is test-only; semver-vs-general split
  stated.

## Round 25 (2026-12-29)

Quality reviewer, all checked in the code and fixed:
- `RELEASE_WORDS` comment: Maven orders only words it does not know after
  a release (alpha…snapshot sort before; `ComparableVersion.java:310-375`).
- `compare` doc states the case rule; helper renamed
  `release_ignoring_case`.
- `is_prerelease` names the Complex arm instead of `_`: `look_similar`
  pairs Complex only with Complex, so one answer for all of them changes
  no result; REFERENCE says `_`/`~` forms move to newer same-separator
  versions. Rejected: applying the word rule to Mess chunks (no realistic
  case found, and the crate splits no release part there).
- `VersionDetector::split_prefix` is the one home for the prefix split
  (follow.rs `unwrap_or` and derivation `strip_prefix` fallbacks were
  dead); `prefix` removed.
- `web_url::TAG_PREFIX` shared by `ArchiveRev::with_tag_ref`.
- Interactive stdin read errors propagate (were read as quit): checked by
  hand with a file:// remote: bad UTF-8 exits 1 and writes nothing; EOF
  quits; `y` writes. No automated test (interactive mode needs a remote).

Bug reviewer, checked and fixed:
- MEDIUM, regression vs v0.7.1: inherited `GIT_LFS_SKIP_SMUDGE` /
  `GIT_LFS_SKIP_DOWNLOAD_ERRORS` left pointer files (wrong hash, no
  error) once LFS filters were installed before the clone (round 18).
  `git_command` removes every inherited `GIT_LFS_*` variable (nixpkgs'
  builder sees none: `impureEnvVars` is proxy/netrc only). Test:
  `inherited_env` now clones a file:// LFS repo with SKIP_SMUDGE set;
  fails without the fix (pointer hash). Rejected: removing only the two
  named variables (every git-lfs variable is outside the builder's view).
  flake.nix: `nativeCheckInputs = runtimeDepsFor pkgs` so the sandbox
  tests have git-lfs.
- LOW (as in v0.7.1): `rc9` sorted after `rc10`. `release_order` compares
  digit runs as numbers (leading zeros dropped), words lowercased; number
  before word, as the crate orders Numeric before Alphanum.
  `1.3-rc1 → 1.3-SNAPSHOT` follows from lexical words and matches Maven's
  order (rc < snapshot).
Round 25 in a4d4ba4, bump 73b1f7d.

## Round 26 (2026-12-30)

- User chose option 1: `git_command` does `env_clear()` and passes only
  `PASSED_ENV`: of fetchgit's `impureEnvVars`
  (`pkgs/build-support/fetchgit/default.nix:228-248`,
  `lib/fetchers.nix:17-35`) the variables git and its libraries read
  (proxy list, `NIX_SSL_CERT_FILE` (nixpkgs OpenSSL
  `nix-ssl-cert-file.patch`), `GIT_PROXY_COMMAND`, `SOCKS_SERVER`), plus
  host-run needs `PATH`, `TMPDIR`, `SSL_CERT_FILE`, `GIT_SSL_CAINFO`,
  `SSH_AUTH_SOCK` (ssh URLs, which v0.7.1 could fetch). Left out:
  `NIX_GIT_SSL_CAINFO` and `FETCHGIT_HTTP_PROXIES` (read only by
  nixpkgs' shell script; its `GIT_SSL_CAINFO=` assignment is not
  exported). Replaces round 25's `GIT_LFS_` scan and `USER_GIT_ENV`.
  Rejected: growing the deny-list. Evidence: `inherited_env` now also sets
  `GIT_ATTR_SOURCE` (no deny-list named it); the old code fails ("bad
  --attr-source"), the allow-list passes. Live HTTPS check: v0.7.1 tag
  hash `sha256-2aE6…` equals `builtins.fetchGit` + `nix hash path`.
- Quality reviewer, checked and fixed: complex versions now compare
  separators (`1.2_1` no longer moves to `1.3~1`; test failed before);
  one `mess_segments` iterator; `RefKind::namespace()` is the one home of
  `refs/tags/`/`refs/heads/` (ls-remote parsing, archive URLs,
  `with_tag_ref`); `ReleaseRun` stores only digits with a hand `Ord`,
  documented as the tool's own order (`1.2-2ubuntu1` < `1.2-3`, test);
  stderr flush propagated; duplicate assertion; AGENTS.md names.
  Not done: `VersionDetector` → free functions (pre-existing, rename
  churn), `look_similar` private tests (cover a real rule).
- The round-26 bug review was stopped unfinished (machine ENFILE outage);
  round 27 covers it.
Round 26 in eb5e25d, bump 736ef85.

## Round 27 (2026-12-30)

Both reviewers: no high/medium. Checked in the code and fixed:
- Zero stored two ways in `ReleaseRun` (round 26 slip: numeric chunk
  skipped the zero strip): `1.2-0ubuntu1` sorted before `1.2-0`. One
  constructor `ReleaseRun::number`; tests failed before.
- A release word only counted when the whole release part names a
  release: word + digits in the first chunk, later chunks numeric
  (`1.3-final-rc1`, `1.3-release-candidate-1`, `1.3-release.rc1` are
  pre-releases; `1.3-sp1.2` a release). Reproduced end to end by the bug
  reviewer; tests failed before.
- `PASSED_ENV` rule stated as "reaches the remote, never the content":
  added `SSL_CERT_DIR`, `GIT_SSL_CAPATH` (consistency with the CA-file
  variables), `GIT_SSH_COMMAND`, `GIT_SSH`, `GIT_SSH_VARIANT`,
  `KRB5CCNAME` (0.7.1 fetches over ssh/Kerberos). Left out:
  `GIT_SSL_NO_VERIFY` (turns off TLS checks), `LD_LIBRARY_PATH` (the
  package runs Nix's git), `GIT_TRACE*`. REFERENCE says
  `FETCHGIT_HTTP_PROXIES` is not read (as in 0.7.1).
- `TAG_PREFIX` alias removed (`RefKind::Tag.namespace()` everywhere);
  `LOCAL_GIT_ENV` doc names its users; `is_commit_hash` lowercase-only
  with source (nixpkgs `clone_user_rev`); doc nits.
- Not done: a shared `git_without_local_env()` for the four
  `LOCAL_GIT_ENV` loops (three are test helpers in two crates).
Bug reviewer evidence: tests pass; HTTPS prefetch of octocat/Hello-World
matches nixpkgs' nix-prefetch-git.
Round 27 in dd6c50a, bump 39d784e.

## Round 28 (2026-12-30)

Quality reviewer ("nothing significant"), checked:
- `is_commit_hash` doc cited nixpkgs' any-length rule for a 40-char
  check. Kept two rules on purpose: `is_commit_hash` = full commit id the
  rules keep pinned (`git ls-remote` form); `UserRev` = how a checkout
  fetches `rev` (nixpkgs `clone_user_rev`). Doc now says so. Rejected: one
  shared predicate (would make date tags like `20240101` "pinned" on
  archive fetchers). Known gap: an abbreviated hash (`deadbeef12`) is read
  as prefix `deadbeef` + version `12`; it only moves if a tag with that
  prefix exists.
- `PASSED_ENV` doc accounts for `NIX_GIT_SSL_CAINFO`,
  `FETCHGIT_HTTP_PROXIES`, `netrcImpureEnvVars`.
- Deferred: trimming AGENTS.md architecture entries to owners only (doc
  drift, not a bug). Skipped: `release_order` Numeric arm via
  `release_runs` (would undo round 26's direct construction).

Bug reviewer: no bugs (ssh via GIT_SSH_COMMAND end to end matches
nixpkgs' hash; flake `?ref=` and `ref =` moves checked). Lows applied:
- One later-chunk rule for both first-chunk kinds: `1.3-1.rc1` is a
  pre-release like `1.3-final-rc1`; `1.3-1.1`, `1.3-2ubuntu1` releases
  (test failed before). The round-27 zero test's second case became
  `1.2-rc.0a` vs `1.2-rc.0` (both pre-releases), as `1.2-1.0a` is now a
  pre-release.
- `PASSED_ENV` gains git's client-certificate variables (`GIT_SSL_CERT`,
  `_TYPE`, `GIT_SSL_KEY`, `_TYPE`, `GIT_SSL_CERT_PASSWORD_PROTECTED`;
  git-config(1)): same "reaches the remote" rule as Kerberos.
  `GIT_SSL_CIPHER_LIST`/`GIT_SSL_VERSION` not added (TLS tuning, no
  report of need).
- web_url test helper uses `is_commit_hash`.
- Kept: `1.3-sp-1` is a pre-release (crate keeps `-1` in the chunk).
Round 28 in 5ca323d, bump c4ba429.

Round 28 delta check (5ca323d), one MEDIUM from my own round-28 change:
requiring numeric later chunks after a digit-led first chunk made Ubuntu
revisions on a Debian NMU (`1.3-2.1ubuntu1`, `1.3-1.1build1`)
pre-releases, so a ref there moved back to `1.3-2` and stable refs
skipped them. Reverted that part (8da65f2): a digit-led release part is
a release whatever follows; the later-chunk check stays for release
words. `1.3-1.rc1` is a release again (rare; round 28's low #1, which I
should not have applied). Test `an_ubuntu_revision_never_moves_back_to_
its_debian_base` (reviewer's repro). The behaviour equals dd6c50a's for
digit-led parts, which round 28's full bug review passed, so the review
loop ends here: rounds 28 (both reviewers) found no bug.
Also noted, not changed (as in v0.7.1): `compare` ignores build metadata,
so `2.0-1+deb12u1` never moves to `+deb12u2`.

## 2026-12-29 — A directory search skips what git ignores

- What: searching a named directory for `*.nix` files uses the `ignore` crate with git's rules only (`.gitignore` files including parents, `.git/info/exclude`, the global excludes file; inside a git repository only, as ripgrep). Hidden files are still searched and `.ignore` files are not read. A named path is always read; `--no-ignore` turns the skipping off. A malformed ignore file is an error.
- Why: an ignored file is never part of a flake build (a flake sees only git-tracked files), so updating it is wasted work, and a problem in it (such as in a git worktree kept in a globally ignored directory) would fail the run for nothing.
- Evidence: in a test repo with an ignored `wt/` and a hidden `.hid/`, ripgrep, ruff, black and alejandra skip `wt/`; statix (`-u` "Don't respect .gitignore files") and treefmt (`--walk auto`, git) respect it by their help; deadnix and nixfmt read it; 0.8.0 read it. CLI tests written first failed on 0.8.0 (three of five).
- Rejected: only git-tracked files (`git ls-files`, as flakes see them): skips a new file not yet added, surprising for an update tool. Skipping hidden directories as ripgrep does: a separate rule the tools disagree on; not needed for the case.

## 2026-12-30 — flake-file inputs are read by their literal option path (issue #22)

- What: an opt-in rule `flake-file` reads `flake-file.inputs` and `config.flake-file.inputs` of a file's module (its expression, through functions, `let ... in` and `with`). An input's set may be the body of a function. An input's name in a problem is its full path (`inputs.x`, `flake-file.inputs.x`).
- Why: flake-file declares the option under that fixed name (`modules/options/inputs.nix`), of submodule type, which accepts a function. So the attribute path alone identifies it, without evaluating which module declared it.
- Off by default (owner's decision): the option's name is the only evidence a static tool has that flake-file declared it.
- While `flake-file` is enabled, `flake` skips a `flake.nix` flake-file generated, by its header; `flake` alone still reads it. Its inputs are a copy of the modules', `write-flake` overwrites any edit to it, and a `# pin` in a module is not copied to it, so checking it could move a pinned input. Rejected: skipping by file name or by finding modules in the same run (a file's result would depend on which others were named). A custom header is not recognized; the file is then read as any flake.
- Rejected: any `*.inputs` (other modules use the name for other things); a bare `inputs` in a function file, which flake-file's `flake-options` module aliases (`modules/flake-options.nix`) but nothing in the file tells apart; matching at any depth, which would read `inputs.flake-file.inputs.x.url`, an override of flake-file's own input.
- `mkDefault`, `mkForce`, `mkOverride` and `mkIf` (nixpkgs `lib/modules.nix`) are read through: their last argument is the value defined, and flake-file's docs use `lib.mkDefault` for URLs. A condition is not evaluated.
- Not read: `mkMerge` lists, other calls, and modules nested in another expression (an argument of `mkFlake`).

## 2026-12-30 — `cargoHash` and `npmDepsHash` are computed from the source's lockfile

- What: `build-rust-package` and `build-npm-package` update the dependency hash with the source. Cargo: a port of the staging step of nixpkgs' `fetch-cargo-vendor-util.py`, the only fixed-output part of `fetchCargoVendor`, so no `cargo` is run. npm: nixpkgs' `prefetch-npm-deps` vendored as the crate `prefetch-npm-deps/` (nixpkgs 28546d7, MIT).
- Why vendored (owner's decision): it is Rust, and needing nixpkgs' binary on PATH would break installs without the Nix package. Its HTTP client (isahc, which needs libcurl) is replaced by the caller's download function, its nix-nar by our NAR encoder.
- A lockfile nixpkgs patches first is `Problem::HashNotReproducible`: some support is better than none (owner), and a version moved beside a stale hash breaks the build.
- Different from upstream: npm tarballs are checked against the lockfile's integrity, and a packument that fails to download is an error unless the registry does not have it (404); any other answer, 429 included, is retried and then an error; upstream relies on the expected hash to catch both, which does not exist yet here.
- Downloads share one `ureq` agent (one connection per file meant a DNS lookup per crate, and lookups failed under load) and limit only the time to connect: `ureq` 3.3.0 counts the time the body takes against `timeout_recv_response` and has no limit per read, so a transfer that stalls midway hangs.
- npm git dependencies are packed by tar with umask 022 and no variable but `PATH`: with the caller's umask, `TAR_OPTIONS`, `GZIP` or `TAPE` the hash differs from nixpkgs'.
- Read only from a call with a plain, version-shaped `version` and a fetcher call at `src`, as the version update itself; other calls are left alone without an error (REFERENCE.md says so).
- Evidence: nixpkgs' published hashes reproduced for hyprnome, hyprsome, hyprland-workspaces, tomlq and chainsaw (git dependencies), seriesoftubes, hyperpotamus and send (fetcher version 2, 1,978 packages), and nixpkgs' own `prefetch-npm-deps` tests hosted-git-deps, empty-cache and file-dependencies-lockfile-v1.
- Not updated: a hash nested in `cargoDeps`, `npmDeps` or `cargoLock.outputHashes`, as `vendorHash` is not.
- Rejected: asking Nix to build with a fake hash (needs evaluation); registries other than crates.io (no case yet).
- nix-nar stays dropped (round 18): 0.6.0 still marks a file executable for any `x` bit (`src/enc/filesystem.rs`, `0o111`) and refuses names that are not UTF-8; both were run against `nix hash path`.

## 2026-12-30 — npm `patches` and `postPatch` stay an error, like `cargoPatches`

- What: a needed `npmDepsHash` is an error whenever the call sets `patches`, `prePatch` or `postPatch`, whether or not they touch the lockfile.
- Why: one consistent rule for Cargo and npm (owner).
- Rejected: an error only when a local patch file changes the lockfile or the script names it. Evidence for it, in nixpkgs: 20 of 64 npm packages with local patch files patch the lockfile; 33 of 151 with a `postPatch` name it.

## 2026-12-30 — `flake` always leaves out a generated flake

- What: the `flake` rule skips a file with a comment outside its expression that contains `do not edit` (any case, spaces or hyphens), whichever rules are enabled. Replaces, in "flake-file inputs are read by their literal option path", the skip that needed flake-file's own header and the `flake-file` rule enabled.
- Why (owner): enabling one rule should not change what another does, and any generator's marker means the same: an edit is overwritten. Also covers a custom flake-file header that says so.
- Cost: with the default rules a generated flake is skipped without a message.
- Rejected: updating both files (a `# pin` in a module is not copied to the generated flake, so a pinned input could move there); merging `flake-file` into `flake` (it would be on by default).

## 2026-12-30 — A comment after an attribute's `;` on its line belongs to it

- What: `# pin` and `# follow:` after `x = ...;` on the same line apply to `x` and its value, in `NixNode::find_comment`, so every rule reads them. Inside a call's argument set they still apply to the call, too.
- Why: `x.url = "..."; # pin` was ignored without a message and `x` moved. rnix puts that comment in the enclosing set.
- With several attributes on the line, only the last one is marked.

## 2026-12-30 — An error leaves its own source alone; the other updates are written

- What: `update` writes every update that resolved, also in files with an error and after `--interactive` prompts; the run still prints each error and exits 1. Replaces the all-or-nothing writing of the "CLI is `check`/`update`" and `fails_run` entries (2026-12-28), whose exit codes stay.
- Why (owner): sources are independent, unlike the entries of one `flake.lock`, and some fail on every run (a package that patches its lockfile), which blocked everything else until pinned. A source's edits are one group, so it never gets a version without its hash.
- Kept: a file that cannot be opened for writing, or that changed since it was checked, still stops the run before any write.

## 2026-12-30 — `# follow:semver` and `# follow:regex` move a flake input's ref by tag name

- What: on a flake input with a `ref` or `?ref=`, the two directives write the name of the tag they pick (issue #24). Replaces the rule that any `# follow:` on a flake input is an error; `# follow:branch` stays an error, and any directive on an input without a ref, which was read as no input and ignored, is one too. `follow::TagPolicy` holds the rule for every ref that can only name a tag.
- Why: `flake.lock` has the input's commit, so the ref names a tag; without this only `# pin` could keep an input off a new major version. A branch needs no tool: the URL names it and `nix flake update` moves it.
- As on a fetcher, the directive says where the ref is, so a ref outside it moves back (`v2.0.0` with `^1.0`), and one that matches nothing is an error. Unlike on a fetcher, whose commit has no prefix, `semver` keeps the prefix of the current version, as an update without a directive does: a repository tagging `lib-v1.0.0` and `cli-v1.1.0` would otherwise move one to the other. `regex` matches the whole tag, so it states the prefix itself.
- An input with `rev=` in its URL never moves, directive or not: Nix fetches that commit whatever the ref says (checked with `nix eval`), so a new ref would misname the source. The locked URL `nix flake metadata` prints has both.
- Rejected: moving only forward (a directive added to lower a version would do nothing, silently).

## 2026-12-30 — A tag on a `git+` flake URL is written `refs/tags/<tag>`

- What: any update of a `git+` input's ref, with a directive or not, writes the full name, and a `refs/tags/` already there is read as part of the tag. Forge shorthands keep the form written.
- Why: Nix fetches a bare ref of a remote `git+` URL as `refs/heads/<ref>`, so the bare tag written until now could not be fetched.
- Evidence: `nix flake metadata` (2.35.6) on this repository: `git+https` fails with `couldn't find remote ref refs/heads/v0.9.0` for `?ref=v0.9.0` and locks `?ref=refs/tags/v0.9.0`; `github:` locks with the full name, and a local `git+file` repository with either.

## 2026-12-30 — GitHub release tarball URLs move by tag

- What: `fetchTarball` moves `https://github.com/<owner>/<repo>/releases/download/<tag>/<name>.tar.gz` (issue #20, pull request #23). Every whole occurrence in `<name>` of the tag, or else of its version without the prefix (with `_` read as `.` when only that matches), moves with it; any other name stays. `# follow:semver` and `# follow:regex` pick the tag by name, as on a flake input; `# follow:branch` is an error, since a release asset is served under its tag only.
- Why: source tarballs usually name their version, so a kept name would give a 404. An occurrence inside a longer number or word (`1.2` in `1.2.1`, `3.1.2`, `11.2`) names something else.
- A call without a hash is downloaded before it moves: unlike an archive, an asset need not exist for a tag.
- Rejected: other archive formats (`UnpackedTarball` reads gzip only); `releases/latest/download/` (names no tag); Gitea's release URLs (not asked for).

## 2026-12-31 — One version rule for every tag; other schemes use `# follow:regex`

- What: a tag is a prefix, a release and an optional pre-release, which starts at the first `-` before a letter. The prefix ends at the first number that is not part of a name (`log4j-2.17`). Shape and order both come from the runs of digits, letters and separators. Replaces the separate rules for semantic, general and complex versions, `RELEASE_WORDS` (rounds 23 to 28) and the `versions` crate.
- Why (owner): there is no consensus on version tags, so the rule should be reasonable and short, and an unusual scheme can say what it tracks with a regex.
- Evidence: old and new rules compared on the tags of 34 GitHub projects. The old ones stopped at vim `v9.2.0999` (now `v9.2.1638`), moved stable netty `4.2.9.Final` to `5.0.0.Alpha5` (now `4.2.22.Final`) and `pcre2-10.47` to its release candidate.
- Cost: a word after `-` is always a pre-release, `final` and `sp1` included; a version without a `-<number>` revision does not move to one with it, nor back; `1.0.0-rc9` is older than `1.0.0-rc10`, where semver.org §11 orders the two as text.
- Rejected: every part after `-` as a pre-release, as semver reads it: ICU's `release-76-1` would move to `release-77-rc`.

## 2026-12-31 — `# pin` and `# follow:` mean the same on every source

- What: all three directives work wherever a ref can express what they pick, the `src` of a derivation included. A tag keeps the form of the ref (name for name, commit for commit), a branch is written as its commit, or by name on a flake input; a derivation's `version` moves with a tag and stays for a branch. Replaces: `# follow:` as an error on a derivation's `src`, `# follow:branch` as an error on a flake input, a tag written into `rev` or an archive URL always as its commit, and `# follow:` refused on a `tag` attribute and on a flake input without a ref (which now gets a `?ref=`).
- Why (owner): unusual version tags are for `# follow:regex`, so it has to work everywhere, with one meaning.
- The `src` of a derivation whose rule is disabled stays, with or without a `# follow:`, and is no error: the directive is carried out once the rule is on.
- The derivation rule reads calls without a version-shaped `version` too, since a `# follow:` can move them; without one they stay and get their empty hashes filled, as the fetcher rule did.
- Rejected: writing `0-unstable-<date>` as the version of a followed branch: `git ls-remote` gives no date, and the form is a nixpkgs convention.

## 2026-12-31 — A flake input's `ref` attribute needs a `type`

- What: `ref` next to `url` without `type` is an error; with `type = "git"` it moves, whether or not `url` has the `git+`.
- Evidence: Nix's `parseFlakeInput` (2.4, 2.18.1, 2.35.6) refuses the first ("unexpected flake input attribute 'ref'") and reads the second, checked with `nix eval` 2.35.6.

## 2026-12-31 — A derivation's version moves with the ref it names

- What: a `version` and a ref written out move together when the version is a spelling of the ref (`1.0` beside `rev = "v1.0"`), with or without a `# follow:`, as they already did at a URL `src`. Until now a git `src` needed the two to be equal, and otherwise stayed silently. A ref the version does not name still stays.
- A tag without a number (`nightly`) leaves the version as it is, like a branch. Any other tag the new version cannot be read from is an error: a source never moves and leaves an old version behind silently.
- An annotated tag's commit is the one it points to (the `<tag>^{}` line of `git ls-remote`), not the tag object: GitHub serves no `/commit/<tag object>.patch`.

## 2026-12-31 — Forge flake inputs written as attributes are read

- What: with `type = "github"`, `"gitlab"` or `"sourcehut"`, `owner`, `repo` and `host` name the repository and the `ref` attribute moves, in the form written. One whose `owner`, `repo` or `host` is an expression is left alone, since the repository is unknown.
- Evidence: `GitArchiveInputScheme` in Nix's `src/libfetchers/github.cc` (2.35.6) takes these attributes, and refuses `url` beside them and a `ref` beside a `rev`; checked with `nix flake metadata` 2.35.6. Its API request takes a GitLab subgroup as `group%2Fsub`, as in a URL.

## 2026-12-31 — A source moves by its own ref, whatever its `version` says

- What: a ref or URL written out at a version moves to the newest tag even when the derivation's `version` names another ref; the `version` then stays as written. Replaces, in "A derivation's version moves with the ref it names", a ref the version does not name staying silently at a git `src` and being an error at a URL `src` or with a `# follow:`.
- Why (owner): keeping the two in step is up to the user, who can write the ref as `"v${version}"`.
- Still an error: a version that named the source's tag (or stands beside a commit) and cannot be read from the new one (`k8s1.29.0`), since the tool would cause that mismatch itself.

## 2026-12-31 — A ref built from `version` moves among the tags it can name

- What: for `rev = "v${version}-linux"`, only tags of that form are candidates, and only what stands for `version` in them is compared, for newer versions and for `# follow:semver`; `# follow:regex` still matches the whole tag.
- Why: the newest of all tags was picked first and dropped when the ref could not name it, so a `v2.0` hid `v1.1-linux` silently. Comparing whole tags would also read `-linux` as a pre-release, and so offer `v1.2-rc1-linux` to `v1.0-linux`.

## 2026-12-31 — A `# follow:` on a source that needs evaluation is an error

- What: a source whose ref, location or URL is an expression is still skipped, but not when it has a `# follow:`.
- Why (owner): the directive is a request, and ignoring it leaves the user believing the source is tracked; the same is an error on a flake input.

## 2026-12-31 — A branch named like a version stays

- What: without a `# follow:`, a ref that names a branch and no tag of the repository stays, on every source, even when it is shaped like a version (`release-1.0`).
- Why: it was replaced by a newer tag of that shape, which pins a source that followed a branch. The refs are listed at that point, so the repository tells which it is.

## 2026-12-31 — A comment belongs to one attribute, or to the set it opens

- What: a comment belongs to the attribute before it on its line, else to the one below it, else (right after `{`, or with nothing below) to the set. A derivation's `src` reads those of the derivation, its `version`, the `src` attribute and the fetcher call; a fetcher call and a flake input read those of all their own attributes, since each has one source. Replaces, in "A comment after an attribute's `;` on its line belongs to it" (2026-12-30), that such a comment applies to the enclosing call, too.
- Why (owner): a directive is about what it is written on. A `# follow:` on or above another fetcher call in a derivation moved the `src`, and one on its own line above `x = fetchgit { ... };` was ignored.
- Cost: a comment on or above an unrelated attribute of a derivation (`pname`, `cargoHash`) no longer applies to its `src`.
- Rejected: reading only the comment on the ref attribute: `fetchgit { # follow:` is the natural place for a ref built from `version`, and dropping `hash = "..."; # pin` would unpin sources without a message.
