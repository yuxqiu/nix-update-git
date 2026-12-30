# nix-update-git

Update the git versions pinned in your Nix files, hashes included.

`nix flake update` only moves `flake.lock`. The versions you write yourself,
such as `ref = "v1.0.0"` in a flake input or `rev` and `hash` in a package,
stay old until you edit them. nix-update-git finds the newer tag, computes
the new hash and shows you the change:

```
$ nix-update-git check
flake.nix
  github.com/foo/mylib
    inputs.mylib.ref
    - "v1.0.0"
    + "v2.0.0"
```

`nix-update-git update` then writes it to the file.

## Features

- **One command for a whole repository.** Flake inputs, `fetchFromGitHub` and
  the other nixpkgs fetchers, and packages from `mkDerivation` to
  `buildRustPackage`, in any `.nix` file.
- **Nothing is built or evaluated.** nix-update-git only reads your files, so
  there is no package to name or attribute to point it at. Even `cargoHash`
  and `npmDepsHash` are computed without a build.
- **You choose what moves.** Pin a version, or follow a branch or a range of
  versions, with a comment next to it.
- **Review before you write.** Look at the diff first, or accept changes one
  by one as in `git add -p`.

## Install

Try it without installing:

```sh
nix run github:yuxqiu/nix-update-git -- check
```

### With Home Manager

1. Add nix-update-git to your flake's inputs:

   ```nix
   inputs.nix-update-git.url = "github:yuxqiu/nix-update-git";
   ```

2. Turn it on:

   ```nix
   imports = [ inputs.nix-update-git.homeManagerModules.default ];
   programs.nix-update-git.enable = true;
   ```

### With an overlay

This adds `pkgs.nix-update-git`:

```nix
nixpkgs.overlays = [ inputs.nix-update-git.overlays.default ];
```

### Without Nix

```sh
cargo install --git https://github.com/yuxqiu/nix-update-git
```

You also need `git`, and for some packages
[a few other programs](docs/REFERENCE.md#programs-it-runs).

## Usage

```sh
nix-update-git check                  # show updates, change nothing
nix-update-git update                 # apply them
nix-update-git update --interactive   # ask about each one, like git add -p
```

Each command searches the current directory for `.nix` files, skipping what
git ignores. To choose the files or directories yourself, name them:

```sh
nix-update-git check flake.nix ./packages/
```

### Pin or follow a version

`# pin` keeps a version where it is:

```nix
inputs.mylib.url = "github:foo/mylib?ref=v1.0.0"; # pin
```

`# follow:` makes a fetcher track a branch or a range of versions:

```nix
src = fetchFromGitHub { # follow:branch main
  owner = "foo";
  repo = "mylib";
  rev = "e67cc2e189679f991690ade03d0ee88566d2eb0f";
  hash = "sha256-...";
};
```

On a flake input it limits which tags the input moves to:

```nix
inputs.mylib.url = "github:foo/mylib?ref=v1.0.0"; # follow:semver ^1.0
```

See [Branch following](docs/REFERENCE.md#branch-following) for the other forms.

### Update more kinds of packages

By default, nix-update-git updates flake inputs, fetchers, `mkDerivation` and
`buildVimPlugin`. Everything else is a rule you turn on, for example to update
Rust packages together with their `cargoHash`:

```sh
nix-update-git update --rule build-rust-package   # only this rule
nix-update-git update --rule all                  # every rule
```

`--rule` replaces the defaults; repeat it to combine rules. See the
[list of rules](docs/REFERENCE.md#available-rules).

If you use [flake-file](https://github.com/denful/flake-file), update your
modules and regenerate `flake.nix`:

```sh
nix-update-git update --rule flake-file
nix run .#write-flake
```

## Documentation

- [Reference](docs/REFERENCE.md): every rule, what is and isn't updated,
  errors, and command-line details.
- [Contributing tests](docs/CONTRIBUTING_TESTS.md)

## Acknowledgments

Inspired by
[update-nix-fetchgit](https://github.com/expipiplus1/update-nix-fetchgit).

## License

MIT, see [LICENSE](LICENSE).
