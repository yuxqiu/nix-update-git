# nix-update-git

Update git references in Nix flakes and package expressions.

`nix-update-git` finds newer version tags or branch commits, shows the proposed
changes as a diff, and can apply them in place. It supports flake inputs,
standalone nixpkgs fetchers, `mkDerivation`, `buildVimPlugin`, and opt-in rules
for other package builders.

## Highlights

- Check for updates without modifying files
- Update revisions and their hashes together
- Review changes interactively, hunk by hunk
- Track branches, matching tags, or semantic-version ranges with `# follow:`
- Leave a version fixed with `# pin`
- Process individual `.nix` files or whole directories in parallel
- Fail loudly: any source that cannot be checked fails the run, and nothing
  is written

See the [rule and pattern reference](docs/REFERENCE.md) for supported fetchers,
package builders, URL forms, and directive details.

## Installation

### Run with Nix

```bash
nix run github:yuxqiu/nix-update-git -- check
```

Or add the project to your flake inputs:

```nix
inputs.nix-update-git.url = "github:yuxqiu/nix-update-git";
```

and install it with the Home Manager module:

```nix
imports = [ inputs.nix-update-git.homeManagerModules.default ];
programs.nix-update-git.enable = true;
```

or with the overlay, which adds `pkgs.nix-update-git`:

```nix
nixpkgs.overlays = [ inputs.nix-update-git.overlays.default ];
```

Both build nix-update-git from your nixpkgs, so your overlays and pinned packages apply to it.

### Install from source

```bash
cargo install --git https://github.com/yuxqiu/nix-update-git
```

The installed program requires `git` on `PATH` at runtime, `git-lfs` for a call with `fetchLFS = true`, and GNU `tar` and `gzip` for an `npmDepsHash` whose lockfile names a git dependency (the Nix package brings them all).

## Usage

Check the current directory for available updates:

```bash
nix-update-git check
```

The output is a diff and no file is changed:

```text
flake.nix
  github.com/foo/mylib
    inputs.mylib.ref
    - "v1.0.0"
    + "v2.0.0"
```

Apply all updates:

```bash
nix-update-git update
```

Review each update before applying it:

```bash
nix-update-git update --interactive
```

Interactive mode uses the familiar `git add -p` choices: `y` accepts one
hunk, `n` skips it, `a` accepts it and all remaining hunks, and `q` stops.

Both commands take files and directories; a directory is searched for `*.nix`
files, and with none given they search the current directory. Inside a git
repository the search skips what git ignores (`.gitignore` files,
`.git/info/exclude` and your global excludes file), as ripgrep does;
`--no-ignore` searches those too. A file or directory you name is always read:

```bash
nix-update-git check flake.nix ./packages/
```

### Errors

Like `nix flake update`, a run that finds an error writes nothing.
A repository that cannot be reached, a hash that cannot be fetched, a
`# follow:` directive that matches nothing, cannot be read or carried out, or
sits where it does not apply (a flake input, the `src` of a derivation),
an update that cannot be written with its hash (a hash that is not a string
literal, or a source fetched in a way whose hash this tool does not
reproduce, such as with `postFetch`), a derivation's `src` URL
that would move without its `version`, and a file that cannot be parsed are
all errors: each is printed with its file, the exit code
is 1, and `update` writes no file. The diff of everything that did resolve is
still printed.

Before writing, `update` computes every file's new content, opens every
file for writing and reads it again, so a file it may not write, or one
edited since it was checked, stops the run before any file changes. It then rewrites each file in place, keeping its owner,
permissions, hard links and symlinks. If a write still fails part way (a full
disk, an I/O error), the error names the file that failed, which may be left
truncated or partly written, and the files already written.

The diff goes to stdout; errors, prompts and the closing summary go to
stderr.

### flake-file

The `flake-file` rule updates the inputs that modules declare for
[flake-file](https://github.com/denful/flake-file) as `flake-file.inputs`. While
it is enabled, the `flake.nix` that flake-file generates is left alone; run
`write-flake` afterwards to regenerate it:

```bash
nix-update-git update --rule flake-file --rule flake --rule fetcher \
  --rule mk-derivation --rule build-vim-plugin # --rule replaces the default rules
nix run .#write-flake
```

### Selecting rules

The default rules cover flakes, standalone fetchers, `mkDerivation`, and
`buildVimPlugin`. Choose rules explicitly by repeating `--rule`, or run every
rule with `all`:

```bash
nix-update-git check --rule flake --rule fetcher --rule build-rust-package package.nix

nix-update-git update --rule all
```

The other package-builder rules are opt-in. `build-rust-package` and
`build-npm-package` also update `cargoHash` and `npmDepsHash`, which downloads
every dependency the lockfile names; the rest do not update dependency hashes
such as `vendorHash`. While a package-builder rule is off, the `src` of its
functions keeps its ref or URL; only an empty hash there is filled. The
[rule reference](docs/REFERENCE.md#available-rules) lists every rule and its
default status.

### Shell completion

The Nix package installs completion for bash, zsh and fish. Otherwise, print
the script for your shell and load it from your shell's startup file:

```bash
nix-update-git completions zsh > ~/.zfunc/_nix-update-git
```

### Command-line reference

```text
Usage: nix-update-git [OPTIONS] <COMMAND>

Commands:
  check        Show the available updates as a diff, and change nothing
  update       Apply the available updates
  completions  Print the completion script for a shell

Options:
      --color <COLOR>  Colorize the output [default: auto] [possible values: auto, always, never]
  -h, --help           Print help
  -V, --version        Print version
```

`check` and `update` take `[PATHS]...` (default `.`) and `--rule <RULE>`;
`update` also takes `-i, --interactive`. `--color auto` colors `-`/`+` lines
when the output is a terminal and respects `NO_COLOR`/`CLICOLOR`/
`CLICOLOR_FORCE`, the same convention `git` and `ripgrep` use.

## Documentation

- [Rule and pattern reference](docs/REFERENCE.md) — supported inputs,
  fetchers, builders, and directives
- [Contributing tests](docs/CONTRIBUTING_TESTS.md) — test layout and snapshot
  workflow

## Acknowledgments

Inspired by
[update-nix-fetchgit](https://github.com/expipiplus1/update-nix-fetchgit).
The project includes a pure-Rust implementation of `nix-prefetch-git`, so it
does not require the external `nix-prefetch-git`, `nix-hash`, or `nix-store`
executables at runtime.

## License

[MIT License](./LICENSE)
