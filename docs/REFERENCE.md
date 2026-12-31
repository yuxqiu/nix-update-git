# Rule and pattern reference

Detailed reference for what `nix-update-git` recognizes and how each directive behaves. See the [README](../README.md) for installation and basic usage.

## Rules

`nix-update-git` uses rules to detect and apply updates. Each rule targets a specific pattern. By default, `fetcher`, `flake`, `mk-derivation`, and `build-vim-plugin` are enabled. Additional rules can be selected with `--rule`:

```bash
# Select the default rules plus buildRustPackage
nix-update-git check --rule fetcher --rule flake --rule mk-derivation \
  --rule build-vim-plugin --rule build-rust-package file.nix

# Run all rules
nix-update-git check --rule all file.nix
```

### Available rules

| Rule | Default | Nix function names | Description |
| --- | --- | --- | --- |
| `fetcher` | yes | — | Standalone fetcher calls (`fetchgit`, `fetchFromGitHub`, etc.) |
| `flake` | yes | — | Flake input URLs and refs |
| `flake-file` | no | — | Inputs a module sets for [flake-file](#flake-file-inputs) |
| `mk-derivation` | yes | `mkDerivation` | `stdenv.mkDerivation rec { version = ...; src = fetchX { ... }; }` |
| `build-vim-plugin` | yes | `vimUtils.buildVimPlugin` | Vim/Neovim plugins |
| `build-rust-package` | no | `buildRustPackage` | Rust packages, with their [`cargoHash`](#dependency-hashes) |
| `build-go-module` | no | `buildGoModule`, `buildGoPackage` | Go modules (note: does not update `vendorHash`) |
| `build-python-package` | no | `buildPythonPackage`, `buildPythonApplication` | Python packages |
| `build-dune-package` | no | `buildDunePackage` | OCaml/Dune packages |
| `build-npm-package` | no | `buildNpmPackage` | Node.js packages, with their [`npmDepsHash`](#dependency-hashes) |
| `build-mix-package` | no | `buildMixPackage` | Elixir packages |
| `build-rebar3-release` | no | `buildRebar3Release` | Erlang packages |
| `build-gem` | no | `buildGem` | Ruby gems |
| `build-haskell-package` | no | `buildHaskellPackage`, `mkHaskellPackage` | Haskell packages |
| `build-emscripten-package` | no | `buildEmscriptenPackage` | Emscripten packages |

The `src` of a call of one of the derivation functions above moves with the derivation when that function's rule is enabled: a git fetcher there is updated by the derivation rule, and a `fetchpatch` or `fetchTarball` there by the `fetcher` rule, which moves the derivation's `version` with its URL (see [URL fetchers as a derivation's `src`](#url-fetchers-as-a-derivations-src)). It moves to a newer version only when the call's `version` is a plain string shaped like one; without one, only a [`# follow:`](#pin-and-follow) moves it. When the function's rule is disabled, the `fetcher` rule reads its `src` as if it were pinned, whatever its comments: an empty hash is filled at the current ref or URL, and nothing moves. Enable a derivation rule to get updates for its functions.

The `src` may be written in parentheses, `src = (fetchFromGitHub { ... });`.

## Supported patterns

A ref moves to the newest tag shaped like it: the same prefix (`v`, `release-`, `log4j-`: everything before the first number that is not part of a name) and the same separators, with numbers and words in the same places. So `v1.0` moves to `v1.1`, but not to `v2.0.0`, `1.1` or `v1.1a`, and `3.5a` moves to `3.6b`. A ref that names a branch of the repository and no tag stays, even when it looks like a version (`release-1.0`).

A pre-release is a version with a word after a hyphen (`2.0.0-rc.1`, `2.0-beta2`, `1.3-lts`, `1.3-arm64`), and is older than its release. It counts only when the current ref is one too: `v1.0.0` moves to `v1.1.0`, not to `v2.0.0-rc.1`, while `v2.0.0-alpha` moves to `v2.0.0-rc.1` or `v2.0.0`. A number after a hyphen belongs to the release (`release-76-1` moves to `release-77-1`). Numbers order by value (`rc9` before `rc10`) and words alphabetically, ignoring case. Build metadata after `+` is ignored.

Projects tag their versions in many ways, and no rule fits all of them. For any other scheme, say which tags to track with `# follow:regex` (see [Pin and follow](#pin-and-follow)).

### Flake inputs — separate `ref`

```nix
inputs.mylib = {
  type = "git";
  url = "https://github.com/owner/repo";
  ref = "refs/tags/v1.0.0";
};
# or
inputs.mylib = {
  type = "github";
  owner = "owner";
  repo = "repo";
  ref = "v1.0.0";
};
```

These types are read: `"git"`, where `url` is the URL of the repository, with or without `git+`; and `"github"`, `"gitlab"` and `"sourcehut"`, with an `owner`, a `repo` and, for another instance, a `host`. Nix takes a `ref` attribute next to `url` only with a `type`, so without one it is an error here too.

### Flake inputs — inline `?ref=`

```nix
inputs.mylib.url = "github:owner/repo?ref=v1.0.0";
# or
inputs.mylib = "git+https://example.com/repo.git?ref=refs/tags/v1.0.0";
```

On a `git+` URL a tag is written as `refs/tags/<tag>`, also where the current ref is not: Nix reads a name that does not start with `refs/` as a branch when it fetches a remote one. On a forge shorthand a `refs/tags/` stays if it is there. An input with `rev=` in its URL is left alone, since Nix fetches that commit whatever the ref.

Only these forms are read. An input given any other way (an `https://` tarball, `type = "indirect"`) is left alone; a `# follow:` on it is an error.

Only the `inputs` of the file's top-level attribute set are flake inputs; an `inputs` attribute nested deeper (a module's `specialArgs`, say) is left alone. A `github:`, `gitlab:` or `sourcehut:` shorthand is listed where Nix fetches it: on its `?host=` host when it has one, with a percent-encoded owner decoded (`gitlab:group%2Fsub/repo` is `gitlab.com/group/sub/repo`).

### flake-file inputs

```nix
{ lib, ... }:
{
  flake-file.inputs.mylib = { ... }: {
    url = "github:owner/repo?ref=v1.0.0";
  };
}
```

A module's `flake-file.inputs` (or `config.flake-file.inputs`) option of [flake-file](https://github.com/denful/flake-file) is read like a flake's `inputs`, in any file, by the `flake-file` rule, which is off by default: the option is recognized by its name alone, since telling which module declared it needs evaluation. The module may be an attribute set or a function returning one, with `let ... in` or `with` before it. A value may be wrapped in `mkDefault`, `mkForce`, `mkOverride` or `mkIf` (`url = lib.mkDefault "...";`), and only the string inside changes; an input under `mkIf` is updated whatever its condition. No other `*.inputs` option is read, nor a value in any other call (`lib.mkMerge [ ... ]`). Run flake-file's `write-flake` after an update to regenerate `flake.nix`, which the `flake` rule leaves alone as a generated flake.

### Generated flakes

The `flake` rule leaves alone a `flake.nix` that says it is generated, since the next generation overwrites any edit: one with a comment before or after its attribute set that contains `do not edit`, in any case and with spaces or hyphens (`# DO-NOT-EDIT. This file was auto-generated using ...`). A comment inside the attribute set does not count.

### Fetcher calls

```nix
src = pkgs.fetchFromGitHub {
  owner = "owner";
  repo = "repo";
  rev = "v1.0.0";
  hash = "sha256-...";
};
```

Supported fetcher functions are `fetchgit`, `fetchFromGitHub`, `fetchFromGitLab`, `fetchFromGitea`, `fetchFromForgejo`, `fetchFromCodeberg`, `fetchFromSourcehut`, `fetchFromBitbucket`, `fetchFromGitiles`, `fetchFromRepoOrCz`, `fetchpatch`, `fetchTarball`, and `builtins.fetchGit`.

`builtins.fetchTarball` is hashed as Nix unpacks it: a single top-level directory (not a symlink to one) is stripped, and anything else (a single file, several entries) is kept as it is; `fetchzip`'s `stripRoot` instead needs exactly one top-level entry.

### Release tarballs

```nix
src = fetchTarball {
  url = "https://github.com/owner/repo/releases/download/v1.2.0/pkg-1.2.0.tar.gz"; # v1.3.0/pkg-1.3.0.tar.gz
  sha256 = "...";
};
```

A `fetchTarball` whose `url` is a `.tar.gz` asset of a GitHub release moves to the newest tag, as an archive URL does. Where the file name holds the tag, or its version without the prefix (`1.2.0` for `v1.2.0`, `8.5.0` for `curl-8_5_0`), as a whole version (not `1.2` in `1.2.1` or `11.2`), it moves too; any other file name stays (`source.tar.gz`). A newer tag whose release has no file of that name is an error, so a call without a hash is downloaded, too; `# pin` keeps such a source where it is.

### mkDerivation

`mkDerivation` updates `version` together with the source ref in `src` (priority: `tag` > `rev` > `ref`, where `ref` counts only for `builtins.fetchGit`, the one fetcher that takes it, and `tag` for every fetcher but `builtins.fetchGit`, which refuses it) and refreshes `hash`/`sha256` when needed. A `builtins.fetchGit` `ref` names a branch (Nix reads a `ref` not starting with `refs/` as `refs/heads/<ref>`), so it never moves, and a `# follow:` needs a `rev` there.

Supported source-ref behaviors:

- Ref written out that `version` names (`rev = "v1.0.0"` with `version = "v1.0.0"` or `"1.0.0"`) updates both together. A version ref it does not name moves without it: `version` stays as written, so write the ref as `"v${version}"` to keep the two together. A branch stays.
- Pure commit-hash ref uses `version` to find newer upstream tags, then updates `version` and the ref.
- Empty source ref can be populated from `version`.
- Interpolated source refs that depend on `${version}` (in `rec` or lambda-wrapped attrsets) update `version`; the interpolated ref text stays as-is. Only tags the ref can name count, and only the versions in them are compared: with `"v${version}-linux"`, `v1.0-linux` moves to `v1.1-linux`, whatever `v2.0` or `v1.2-rc1-linux` the repository has.
- A source ref that interpolates anything but the version and plain strings of the same attrset (`${system}`, a `let` variable) needs evaluation, so the source is left alone, and a `# follow:` on it is an error.
- Interpolated source refs that combine `${pname}` and `${version}` (for example `rev = "${pname}-${version}"`) update `version`; the interpolated ref text stays as-is.

Fetcher attributes may also reference `pname` and other pure string attributes from the `mkDerivation` attrset via bare idents or string interpolation, when the attrset is `rec` or lambda-wrapped:

```nix
stdenv.mkDerivation rec {
  pname = "my-package";
  version = "1.0.0";
  src = fetchFromGitHub {
    owner = "my-org";
    repo = pname;                    # bare ident
    rev = "v${version}";
    hash = "sha256-...";
  };
};
```

```nix
stdenv.mkDerivation (finalAttrs: {
  pname = "my-package";
  version = "1.0.0";
  src = fetchFromGitHub {
    owner = "${finalAttrs.pname}-org";  # dotted interpolation
    repo = finalAttrs.pname;            # bare ident
    rev = "v${finalAttrs.version}";
    hash = "sha256-...";
  };
});
```

Any pure string attribute (not just `pname`) from the `mkDerivation` attrset can be referenced this way. Without `rec` or a lambda wrapper, variable references in the fetcher are not resolved and the call is skipped.

```nix
stdenv.mkDerivation rec {
  name = "foo-${version}";
  version = "1.0.0";
  src = fetchgit {
    url = "https://github.com/owner/repo";
    rev = "e67cc2e189679f991690ade03d0ee88566d2eb0f";
    sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
  };
};
```

With a `# pin` comment on the `mkDerivation` call or its `src`, `version` stays as it is; an empty source ref is still filled with `version`, and an empty hash at the current ref. A [`# follow:`](#pin-and-follow) in either place says what the source moves to instead of the newest version.

### URL fetchers as a derivation's `src`

A `fetchTarball` or `fetchpatch` at the `src` of a derivation function moves its URL to the newest tag like any other, and moves the derivation's `version` with it when `version` names the URL's ref, either as written or without the tag's prefix (`8.5.0` also names `curl-8_5_0`):

```nix
stdenv.mkDerivation rec {
  version = "3.0.0";
  src = fetchTarball {
    url = "https://github.com/owner/repo/archive/v3.0.0.tar.gz"; # v4.0.0, with version = "4.0.0"
    sha256 = "...";
  };
}
```

When `version` is shaped like a version but names something else, the URL moves and `version` stays. When `version` is missing, not a plain string or no version, the URL moves only by a `# follow:`; when the derivation function's rule is disabled, it stays where it is (see [Available rules](#available-rules)). `# pin` and [`# follow:`](#pin-and-follow) work on the derivation and on the call.

### Pin and follow

A comment on a source says what it moves to. The same four comments work on flake inputs, on fetcher calls, and on derivations and their `src`:

| Comment                         | The source                                                                                                  |
| ------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| none                            | moves to the newest version tag shaped like its ref ([above](#supported-patterns))                          |
| `# pin`                         | stays                                                                                                       |
| `# follow:semver <requirement>` | is at the newest tag whose version, after a prefix like `v`, satisfies the requirement                      |
| `# follow:regex <pattern>`      | is at the newest tag that matches `^<pattern>$`                                                             |
| `# follow:branch <name>`        | is at the head of the branch                                                                                |

```nix
inputs.stable.url = "github:owner/repo?ref=v1.0.0"; # pin
inputs.mylib.url = "github:owner/repo?ref=v1.0.0"; # follow:semver ^1.0

src = fetchgit { # follow:branch main
  url = "https://github.com/owner/repo";
  rev = "e67cc2e189679f991690ade03d0ee88566d2eb0f";
  hash = "sha256-...";
};

patches = [ (fetchpatch { # follow:branch main
  url = "https://github.com/owner/repo/commit/abc123.patch";
  hash = "";
}) ];

stdenv.mkDerivation rec {
  version = "1.2.0";
  src = fetchFromGitHub { # follow:semver ^1
    owner = "owner";
    repo = "repo";
    rev = "v${version}";
    hash = "sha256-...";
  };
}
```

A comment belongs to the attribute on its line, or to the one below it when it has a line of its own. Right after a `{` it belongs to the whole set. A source reads the comments that belong to:

- the source itself: the attribute it is the value of (`src = ...`, `x = fetchgit { ... }`, `inputs.x = ...`), or its set;
- any attribute of its fetcher call or flake input, such as `rev`, `url` or `hash`;
- for the `src` of a derivation, also the derivation (`mkDerivation { # pin`) and its `version = ...`.

A comment on any other attribute of a derivation is not about its `src`:

```nix
stdenv.mkDerivation {
  version = "1.0.0"; # pin
  src = fetchgit { ... };         # pinned
  # follow:branch main
  vendored = fetchgit { ... };    # follows main
}
```

A `# follow:` says where the source is, not only where it may go: one outside the requirement (at `v2.0.0` with `^1.0`, or at a branch) moves to a tag within it, back if need be. With `semver`, a version tag keeps its prefix (`lib-v1.0.0` does not move to `cli-v1.1.0`); a regex matches the whole tag, prefix included. A `semver` requirement matches only full three-part versions (for a ref built from `version`, in what stands for it or in the whole tag): for `3.4` or `2024.1`, use a regex.

What is written keeps the form of the ref:

- A tag's name replaces a name, and its commit replaces a commit (40 hex digits). On a `git+` flake input the name is `refs/tags/<tag>`, since Nix reads any other as a branch. The `rev` of `builtins.fetchGit` is always a commit, as Nix requires.
- A branch is written as its latest commit. On a flake input it is written by name, since `flake.lock` has the commit.
- A ref written as `refs/tags/<tag>` stays a full one.
- A flake input without a ref gets a `?ref=` in its URL, except with a `type`, where that is an error.
- An archive URL that names its ref as `archive/refs/tags/<tag>` keeps that form for a tag; a commit is written bare (`archive/<sha>`).
- The `version` of a derivation moves with a tag, however its ref is written: `rev = "v${version}"`, `rev = "v1.2.0"` or a commit. It stays when it names another ref than the source's, when the source follows a branch, whose head has no version, when it is no version (`"unstable"`), and when the tag has no number (`nightly`). A `/commit/` URL always gets a commit.

`# pin` wins over `# follow:`. An empty `hash`, `sha256`, `outputHash`, `cargoHash` or `npmDepsHash` of a pinned source is still filled at the current ref (the last two by their [rules](#dependency-hashes)); an existing non-empty hash is left untouched.

#### Where a follow is an error

A `# follow:` that matches nothing, is not written as above, or cannot be carried out is an error:

- `# follow:branch` where only a tag can be named: a `tag` attribute, a ref built from `version`, or the URL of a [release tarball](#release-tarballs).
- A git fetcher call without a `tag` or `rev` written out as a string, or built from the derivation's `version`. A ref that interpolates only other strings (`"v1.0-${os}"`) has nothing to edit.
- A fetcher call whose source needs evaluation to read (`rev = "v${version}-${system}"` with `system` from outside the derivation), whose argument is not an attribute set written out (`fetchgit args`; a comment inside `args` is not read), or that fetches no git repository.
- A `fetchpatch` or `fetchTarball` that gives its source as `urls` only, or whose `url` is not a commit, compare or `.tar.gz` archive URL of GitHub, GitLab, SourceHut, Bitbucket or a Gitea-compatible host (Forgejo, Codeberg), nor a release tarball.
- A derivation whose ref is built from `version` and can name none of the tags that match, or whose new `version` cannot be read from the tag (`k8s1.29.0`).
- A flake input with a `rev`, with a `type` and no `ref`, or whose URL names its ref in the path (`github:owner/repo/main`) or no repository this tool reads.

### Hashes

A source whose ref or URL moves, or whose hash is empty, gets a new hash. That is an error, and the source stays as it is, when the new hash cannot be written or computed correctly:

- The hash attribute is not a string literal (`hash = srcHash;`, `inherit hash;`, `inherit (x) sha256;`): it cannot be updated with the source.
- The call sets a hash this tool does not compute: `sha1` or `sha512` (other than `""`) on a forge fetcher or `fetchpatch`, an `outputHashAlgo` other than `"sha256"` next to `outputHash` (next to `hash` or `sha256`, nixpkgs ignores it), or `narHash` on `builtins.fetchGit`.
- A `fetchpatch` sets `postFetch`, `curlOpts`, `curlOptsList`, `netrcPhase`, `netrcImpureEnvVars`, `recursiveHash`, `executable`, `showURLs`, or a `decode` other than `cat`.
- A git fetcher sets an attribute that changes what nixpkgs hashes on the path it downloads by: `postFetch` (other than `""`) on either path, except a SourceHut archive, whose fetcher replaces it; `extraPostFetch` (other than `""`) or `extension` when a forge's archive is downloaded, except `extension` for GitHub and the Gitea family, whose fetcher sets `"tar.gz"` (`stripRoot` is honoured: the archive is unpacked as it says, by default as the forge's fetcher does, which for Gitiles keeps the root; with `stripRoot`, an archive that does not hold exactly one top-level file or directory is an error, as in `fetchzip`, and so is one holding only a symlink, which `fetchzip` unpacks by where it points in the build sandbox); `preFetch` or `postCheckout` (other than `""`), `fetchTags = true` or any `gitConfigFile` when the repository is checked out. A non-empty `postCheckout` also makes a forge fetcher check out, as in nixpkgs.
- A git checkout combines attributes nixpkgs' `fetchgit` refuses: `nonConeMode = true`, or a `rootDir` (which sets it by default), without a `sparseCheckout` (`fetchFromGitLab` passes `sparseCheckout = [ ]` when the call sets none), or `leaveDotGit = true` with `rootDir`.
- An attribute the hash depends on cannot be read without evaluating Nix: it is set through `inherit` (`inherit fetchSubmodules;`), to an expression (`stripLen = n;`, `stripLen = -1;`, `rootDir = "${dir}/sub";`), to a value of another type (`deepClone = "yes";`), or to a list with an item that is not a plain string (`sparseCheckout = [ dir ];`). `null` counts as unset only where the nixpkgs fetcher takes it as the default (`tag`, `rev`, and `fetchgit`'s `leaveDotGit`, `sparseCheckout`, `nonConeMode` and `branchName` as each `fetchFrom*` passes them on; `group` for GitLab; `relative`, `extraPrefix` and `netrcPhase` for `fetchpatch`); anywhere else it is an error.

A call whose source cannot be told without evaluating Nix (an `owner`, `repo`, `domain`, `url`, `tag`, `rev` or `ref` that names something this tool cannot resolve, or any computed key such as ` = ...;`) is not read at all. A `fetchFromSourcehut` with a `vc` other than `"git"` fetches a Mercurial repository, which this tool does not update, so it is not read either. A call whose repository, URL or ref attributes are missing, `null` where the fetcher has no default, or of another type (`fetchFromGitHub` without `repo`, `owner = null;`, `url = 5;`, `rev = 5;`) is an error. Other attributes this tool does not know are ignored.

A forge fetcher is hashed from the forge's archive unless an attribute makes its nixpkgs fetcher check the repository out, by that fetcher's own rule: `forceFetchGit`, `leaveDotGit`, `deepClone`, `fetchLFS`, `fetchSubmodules`, a non-empty `rootDir`, `sparseCheckout` or `postCheckout` for GitHub, Gitea, Codeberg and Forgejo; the same without `postCheckout` for Bitbucket; without `fetchLFS`, `rootDir` and `postCheckout` for GitLab; only `fetchSubmodules` for SourceHut; never for Gitiles and repo.or.cz. A git checkout (`fetchgit`, or such a forge fetcher) includes submodules as the fetcher does by default: `fetchgit` checks them out, the `fetchFrom*` fetchers do not, unless `fetchSubmodules` says otherwise. GitLab and Bitbucket check out without `.git` unless `leaveDotGit` says otherwise, as their nixpkgs fetchers pass `leaveDotGit = false`; elsewhere, and where `leaveDotGit = null`, `deepClone` keeps it, as `fetchgit` does. A `rootDir` must stay inside the checkout, also through symlinks (one naming a symlink hashes the symlink, which `fetchgit` moves to the output), and must be a path `fetchgit`'s `mv` can move: not ending in `.`, and not a symlink followed by `/`; it checks out only `rootDir` (or the `sparseCheckout` patterns) in non-cone mode, as `fetchgit` does. The archive is downloaded from the URL the nixpkgs fetcher builds: `archive/refs/tags/<tag>` for a `tag` on GitHub and the Gitea family, the GitLab API's repository archive, and so on. A checkout reads `rev` as nixpkgs' `nix-prefetch-git` does: a lowercase hex string is a commit, `HEAD` and `refs/…` are refs, and any other name is a tag, so a branch is written `refs/heads/<branch>` (`rev = "main"` fails, as it does in nixpkgs). A checkout runs git with an empty home, without your git configuration, and with no variable of the environment it runs in but those the nixpkgs builder gets and git reads (the proxy variables, `NIX_SSL_CERT_FILE`, `GIT_PROXY_COMMAND`, `SOCKS_SERVER`), `PATH` and `TMPDIR`, and those that let it reach a remote the sandbox cannot: CA certificates (`SSL_CERT_FILE`, `SSL_CERT_DIR`, `GIT_SSL_CAINFO`, `GIT_SSL_CAPATH`), a TLS client certificate (`GIT_SSL_CERT`, `GIT_SSL_KEY` and their `_TYPE` and `GIT_SSL_CERT_PASSWORD_PROTECTED`), ssh (`SSH_AUTH_SOCK`, `GIT_SSH_COMMAND`, `GIT_SSH`, `GIT_SSH_VARIANT`) and Kerberos (`KRB5CCNAME`). As in the nixpkgs builder, a git hook's `GIT_DIR` or a `GIT_LFS_SKIP_SMUDGE` set to speed up clones never changes the hash, and the repository the tool runs in is never touched. `FETCHGIT_HTTP_PROXIES`, which nixpkgs' `nix-prefetch-git` turns into per-URL proxies, is not read: set `http_proxy` and the like instead. Tags and branches are listed with your git configuration (`insteadOf`, credential helpers, `~/.netrc`), as Nix fetches flake inputs and `builtins.fetchGit` with it, but never with the configuration of the repository the tool runs in.

### Dependency hashes

When the `src` of a `buildRustPackage` or `buildNpmPackage` moves, or its `cargoHash` or `npmDepsHash` is `""`, and the rule of that function is enabled, the hash is computed from the lockfile in the source: `Cargo.lock`, or `npm-shrinkwrap.json` or else `package-lock.json`, in the directory `sourceRoot` (and `cargoRoot`) names. Every dependency the lockfile names is downloaded, and checked against its checksum there (a git dependency has none, only its commit). `forceGitDeps`, `forceEmptyCache` and `npmDepsFetcherVersion` are followed.

The call itself must have a `version` written as a plain string shaped like a version, or a `# follow:`, and a supported fetcher call as its `src` (for a `fetchTarball`, the `fetcher` rule must be enabled, too). In any other call (`version = "unstable";`, `inherit version;`, `inherit src;` from a `let`, a `fetchCrate`) the dependency hash is not read: it stays as it is, without an error, even when it is `""` or when the `fetcher` rule moves the source defined elsewhere.

nixpkgs reads the lockfile after unpacking and patching the source, which this tool does not do. So a needed dependency hash is an error when the call sets, to other than `""` or `[ ]` (or `null` for `cargoDeps`, `cargoLock`, `cargoVendorDir` and `srcs`):

- for `buildRustPackage`: `cargoPatches`, `depsExtraArgs`, `srcs`, `preUnpack`, `unpackPhase` or `postUnpack`, or `cargoDeps`, `cargoLock` or `cargoVendorDir` next to `cargoHash`;
- for `buildNpmPackage`: `patches`, `prePatch`, `postPatch` or `srcs`, or `npmDeps` next to `npmDepsHash`.

It is also an error for a `sourceRoot` that needs evaluation, for a computed attribute (`${key} = ...;`, which may be any of these or the hash) unless the call sets `cargoLock` or the like and no hash, for a `src` that is a `builtins.fetchGit` naming a `ref` instead of a `rev`, for a crate from a registry other than crates.io, and for `cargoSha256`, which this tool does not compute. `# pin` leaves such a package alone, unless its dependency hash is `""`. A call without `cargoHash` or `npmDepsHash` moves like any other package: a hash written inside `cargoDeps`, `npmDeps` or `cargoLock.outputHashes` is not updated, in any call.

### Supported URL types

| Type      | Example                              |
| --------- | ------------------------------------ |
| GitHub    | `github:owner/repo`                  |
| GitLab    | `gitlab:owner/repo`                  |
| SourceHut | `sourcehut:~user/repo`               |
| Git HTTPS | `git+https://example.com/repo.git`   |
| Git SSH   | `git+ssh://git@example.com/repo.git` |
| Git local | `git+file:///path/to/repo`           |

## Running

### Which files are read

`check` and `update` take files and directories, by default the current directory. A directory is searched for `*.nix` files. Inside a git repository the search skips what git ignores (`.gitignore` files, `.git/info/exclude` and your global excludes file); `--no-ignore` searches those too. A file or directory you name is always read.

### Errors

Each error is printed with its file, and the exit code is 1. `update` leaves a source with an error exactly as it is, version and hashes, and still writes every other update. These are errors:

- a repository that cannot be reached, or a hash that cannot be fetched;
- a `# follow:` that matches nothing, cannot be read or carried out, or sits on a source with [no ref it can move](#where-a-follow-is-an-error);
- a flake input with a `ref` next to its `url` and no `type`, which Nix refuses;
- an update that cannot be written with its hash (see [Hashes](#hashes) and [Dependency hashes](#dependency-hashes));
- a derivation whose new `version` cannot be read from the tag its source moves to;
- a file that cannot be read or parsed, which is left as it is.

A wrong command line exits with code 2.

### How files are written

Before writing, `update` computes every file's new content, opens every file for writing and reads it again, so a file it may not write, or one edited since it was checked, stops the run before any file changes, unlike the errors above. It then rewrites each file in place, keeping its owner, permissions, hard links and symlinks. If a write still fails part way (a full disk, an I/O error), the error names the file that failed, which may be left truncated or partly written, and the files already written.

### Output

The diff goes to stdout; errors, prompts and the closing summary go to stderr. `--color auto` (the default) colors `-`/`+` lines when the output is a terminal and respects `NO_COLOR`, `CLICOLOR` and `CLICOLOR_FORCE`; `always` and `never` override it.

With `update --interactive`, `y` accepts a hunk, `n` skips it, `a` accepts it and all remaining hunks, and `q` stops.

### Shell completion

The Nix package installs completion for bash, zsh and fish. Otherwise, print the script for your shell and load it from your shell's startup file:

```bash
nix-update-git completions zsh > ~/.zfunc/_nix-update-git
```

### Programs it runs

`git` must be on `PATH`, `git-lfs` for a call with `fetchLFS = true`, and GNU `tar` and `gzip` for an `npmDepsHash` whose lockfile names a git dependency. The Nix package brings them all. `nix-prefetch-git`, `nix-hash` and `nix-store` are not needed.
