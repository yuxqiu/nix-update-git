# Contributing Tests with Insta

This project uses [insta](https://insta.rs/) for snapshot testing. Tests are defined in `tests/snapshot/`.

Each `.nix` file in `data/` is registered as an individual test case (e.g. `fetcher/arkenfox_user_js_hash`), so `cargo test` reports per-file progress without needing `--nocapture`.

## Writing a New Test

1. **Add a Nix file** in `tests/snapshot/data/<category>/<test_name>.nix`

2. **Verify the Nix expression evaluates correctly** by building it with nixpkgs. This confirms the fetcher URL and hash are valid before running the snapshot test:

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

   Replace `<category>/<test_name>.nix` with your actual test file path. Adjust the attribute path (`.src`, `.patch`, etc.) to match what your Nix file exports. A successful build confirms the hash and URL are correct.

3. **Record the remote answers** and generate the snapshot:

   ```bash
   SNAPSHOT_REMOTE=record cargo test --test snapshot -- --exact <category>/<test_name>
   ```

   This asks the network, writes the answers to
   `tests/snapshot/data/<category>/<test_name>.remote.json`, and creates the
   snapshot. Commit both. For review mode (opens your editor for each changed
   snapshot), add `INSTA_UPDATE=new`.

4. **Verify the snapshot** was created at `tests/snapshot/snaps/<category>/<test_name>.snap`

## Test Structure

Nix files in `data/` are processed by the custom test harness in `tests/snapshot/main.rs`:

- Each `.nix` file is discovered and registered as an individual test case via `libtest_mimic`
- Each file is checked in-process via `nix_update_git::checker::check_file` (the same default rule set the CLI uses), not by spawning the compiled binary
- The remote answers come from the fixture's `.remote.json` (`tests/snapshot/remote.rs`: each repository's refs, and each hash with the request it answers), so the suite runs offline and gives the same result every run; a question with no recorded answer is an error naming it
- The result is rendered with `nix_update_git::presentation::render`, the diff the CLI prints, followed by one `Error: ...` line per problem
- The rendered text is what gets snapshot under `snaps/<category>/<test_name>.snap`

### Redacting Non-Deterministic Values

Add a `# redact: new` directive on the first line of the `.nix` file to replace every change's new value with a `<redacted>` placeholder in the snapshot. Use it when the update depends on upstream state (e.g. "latest tag") that changes when the answers are recorded again. Any other field fails the test.

### Disabling Tests

Add a `# ignored` directive on the first line of the `.nix` file to skip the test. Use it for a fixture whose answers cannot be recorded (e.g. a host that refuses automated downloads).

## Updating Existing Snapshots

```bash
INSTA_UPDATE=always cargo test --test snapshot                          # from the recorded answers
SNAPSHOT_REMOTE=record INSTA_UPDATE=always cargo test --test snapshot   # from the network
```

## Running Tests

```bash
cargo test                     # everything, offline
cargo test --test snapshot     # snapshot tests only
cargo test --test snapshot -- fetcher/arkenfox_user_js_hash   # one snapshot test
cargo test --test mod          # integration tests only
```
