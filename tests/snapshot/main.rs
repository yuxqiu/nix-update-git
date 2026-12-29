mod remote;

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use libtest_mimic::{Arguments, Failed, Trial};
use nix_update_git::checker::check_file;
use nix_update_git::presentation::{FileDiff, render};
use nix_update_git::rules::{build_registry, default_rule_ids};
use remote::{Recorder, Replay};
use walkdir::WalkDir;

/// The first line of the fixture `nix_path`. A fixture that cannot be read
/// fails the run.
fn first_line(nix_path: &Path) -> String {
    let content = fs::read_to_string(nix_path)
        .unwrap_or_else(|e| panic!("{}: could not read: {e}", nix_path.display()));
    content.lines().next().unwrap_or("").to_string()
}

/// Whether the fixture's first line is `# redact: new`, which hides the new
/// values. Any other field is an error.
fn redacts_new_values(nix_path: &Path) -> Result<bool, Failed> {
    let first_line = first_line(nix_path);
    let Some(fields) = first_line.strip_prefix("# redact:") else {
        return Ok(false);
    };
    for field in fields.split_whitespace() {
        if field != "new" {
            return Err(format!("unknown redact field '{field}'; the only one is 'new'").into());
        }
    }
    Ok(true)
}

/// Check if the `.nix` file has a `# ignored` directive on its first line.
fn is_ignored(nix_path: &Path) -> bool {
    first_line(nix_path).starts_with("# ignored")
}

/// Runs the checker in-process (the rule set the CLI runs by default) against
/// the fixture's remote answers (see `remote`), and renders the result as
/// diff text, with the new values hidden when `redact_new` is set.
fn render_snapshot(nix_path: &Path, redact_new: bool) -> Result<String, Failed> {
    let registry = build_registry(&default_rule_ids());
    let check = |remote: &dyn nix_update_git::remote::Remote| {
        check_file(nix_path, &registry, remote)
            .map_err(|e| Failed::from(format!("check_file failed: {e}")))
    };
    let fr = if remote::recording() {
        let recorder = Recorder::default();
        let fr = check(&recorder)?;
        recorder
            .save(nix_path)
            .map_err(|e| Failed::from(format!("{e:#}")))?;
        fr
    } else {
        check(&Replay::load(nix_path).map_err(|e| Failed::from(format!("{e:#}")))?)?
    };
    let mut diff = FileDiff::from_result(&fr);

    if redact_new {
        for hunk in &mut diff.hunks {
            for change in &mut hunk.changes {
                change.new = "<redacted>".to_string();
            }
        }
    }

    // color=false: snapshots are plain-text fixtures, not a color test.
    let mut text = render(&diff, false).unwrap_or_default();
    // Problems are part of the result, as they are of a run: a fixture whose
    // source cannot be checked records the error, and a request that fails
    // (an unreachable forge) shows up as a mismatch naming it.
    for problem in &fr.problems {
        let _ = write!(text, "\nError: {problem}");
    }
    Ok(text)
}

/// Discover all `.nix` files under `data/`, sorted for deterministic order.
fn discover_nix_files(data_dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = WalkDir::new(data_dir)
        .into_iter()
        .filter_map(std::result::Result::ok)
        .filter(|entry| {
            entry.file_type().is_file() && entry.path().extension().is_some_and(|ext| ext == "nix")
        })
        .map(walkdir::DirEntry::into_path)
        .collect();
    files.sort();
    files
}

/// Compute the snapshot directory for a given nix file.
///
/// Given `data/fetcher/foo.nix`, returns `snaps/fetcher/`.
fn snapshot_dir_for(nix_path: &Path, data_dir: &Path) -> PathBuf {
    let relative = nix_path.parent().unwrap_or(data_dir);
    let relative = relative.strip_prefix(data_dir).unwrap_or(relative);
    Path::new("snaps").join(relative)
}

/// Run a single snapshot test for one `.nix` file.
fn run_snapshot_test(nix_path: &Path, data_dir: &Path) -> Result<(), Failed> {
    let redact_new = redacts_new_values(nix_path)?;

    // Render using a path relative to the workspace root, not the absolute
    // path `discover_nix_files` walks with — otherwise the snapshot bakes in
    // a machine-specific absolute path. `cargo test` runs with the package
    // root as its working directory, so the relative path still resolves.
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let relative_path = nix_path.strip_prefix(manifest_dir).unwrap_or(nix_path);

    let output_for_insta = render_snapshot(relative_path, redact_new)?;

    let snap_dir = snapshot_dir_for(nix_path, data_dir);
    let snapshot_name = nix_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");

    // Compute input_file metadata relative to the workspace root,
    // matching what `insta::glob!` sets automatically.
    let input_file = relative_path.to_string_lossy().into_owned();

    insta::with_settings!({
        prepend_module_to_snapshot => false,
        snapshot_path => snap_dir,
        snapshot_suffix => "",
        input_file => &input_file,
    }, {
        insta::assert_snapshot!(snapshot_name, output_for_insta);
    });

    Ok(())
}

fn main() {
    let args = Arguments::from_args();

    // Resolve data/ relative to this test file's directory.
    let base_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshot");
    let data_dir = base_dir.join("data");

    let nix_files = discover_nix_files(&data_dir);

    let tests: Vec<Trial> = nix_files
        .into_iter()
        .map(|path| {
            // Test name: relative path from data/, without extension
            // e.g. "fetcher/arkenfox_user_js_hash"
            let name = path
                .strip_prefix(&data_dir)
                .unwrap_or(&path)
                .with_extension("")
                .to_string_lossy()
                .into_owned();

            let ignored = is_ignored(&path);
            let data_dir_clone = data_dir.clone();
            Trial::test(name, move || run_snapshot_test(&path, &data_dir_clone))
                .with_ignored_flag(ignored)
        })
        .collect();

    libtest_mimic::run(&args, tests).exit();
}
