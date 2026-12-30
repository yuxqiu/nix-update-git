mod interactive;

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, Parser};
use nix_update_git::checker::{FileResult, check_file};
use nix_update_git::cli::{Cli, ColorMode, Command, Selection};
use nix_update_git::patch;
use nix_update_git::presentation::{FileDiff, render, sanitize};
use nix_update_git::remote::LiveRemote;
use nix_update_git::rules::{Update, build_registry};
use rayon::prelude::*;

/// What a run does with the updates it finds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Print the diff.
    Check,
    /// Print the diff and write every update.
    Update,
    /// Ask about each change and write the accepted ones.
    UpdateInteractively,
}

/// Whether `stream` gets color under `mode`: `Auto` follows
/// `NO_COLOR`/`CLICOLOR`/`CLICOLOR_FORCE` and terminal detection (via
/// `anstream`), the convention `git` and `ripgrep` use.
fn use_color(mode: ColorMode, stream: &impl anstream::stream::RawStream) -> bool {
    match mode {
        ColorMode::Always => true,
        ColorMode::Never => false,
        ColorMode::Auto => matches!(
            anstream::AutoStream::choice(stream),
            anstream::ColorChoice::Always | anstream::ColorChoice::AlwaysAnsi
        ),
    }
}

/// The files a run reads: each named file whatever its extension, and every
/// `*.nix` file under each named directory. Inside a git repository a
/// directory search skips what git ignores there (`.gitignore` files,
/// `.git/info/exclude`, the global excludes file), as ripgrep does, unless
/// `no_ignore`; a named path is read even when git ignores it. A file reached more than once
/// (named twice, named and inside a named directory, or through another
/// symlink or hard link) is read once, in the order it was first reached:
/// writing it twice would write the second change over the first.
fn collect_files(paths: &[PathBuf], no_ignore: bool) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |file: PathBuf| -> Result<()> {
        let metadata = fs::metadata(&file)
            .with_context(|| format!("{}: could not resolve", file.display()))?;
        if seen.insert((metadata.dev(), metadata.ino())) {
            files.push(file);
        }
        Ok(())
    };
    for path in paths {
        let metadata = fs::metadata(path).with_context(|| format!("{}", path.display()))?;
        if metadata.is_file() {
            add(path.clone())?;
        } else if metadata.is_dir() {
            // Git's own ignore rules only: hidden files are searched, and
            // ripgrep's `.ignore` files are not read.
            let walk = ignore::WalkBuilder::new(path)
                .follow_links(false)
                .hidden(false)
                .ignore(false)
                .git_ignore(!no_ignore)
                .git_exclude(!no_ignore)
                .git_global(!no_ignore)
                .parents(!no_ignore)
                .build();
            for entry in walk {
                let entry = entry.with_context(|| format!("{}: could not list", path.display()))?;
                // An ignore file that could not be read or parsed.
                if let Some(error) = entry.error() {
                    bail!("{}: {error}", entry.path().display());
                }
                if entry.file_type().is_some_and(|kind| kind.is_file())
                    && entry.path().extension().is_some_and(|ext| ext == "nix")
                {
                    add(entry.into_path())?;
                }
            }
        } else {
            bail!("{}: not a file or directory", path.display());
        }
    }
    if files.is_empty() {
        bail!("no .nix files found in the given paths");
    }
    Ok(files)
}

/// Checks every file and prints every problem. Returns the results of the
/// files that could be read, and whether any problem was found.
fn check_files(selection: &Selection) -> Result<(Vec<FileResult>, bool)> {
    let files = collect_files(&selection.paths, selection.no_ignore)?;
    let registry = build_registry(&selection.rule);
    let remote = LiveRemote::default();
    let results: Vec<Result<FileResult>> = files
        .par_iter()
        .map(|p| check_file(p, &registry, &remote))
        .collect();

    let mut file_results = Vec::new();
    let mut found_problem = false;
    for result in results {
        match result {
            Ok(fr) => {
                for problem in &fr.problems {
                    report_error(format!("{}: {problem}", fr.file_path.display()));
                    found_problem = true;
                }
                file_results.push(fr);
            }
            Err(e) => {
                report_error(format!("{e:#}"));
                found_problem = true;
            }
        }
    }
    Ok((file_results, found_problem))
}

/// Writes each file's new content. Every new content is computed first
/// (overlapping edits abort before any write), then every target is opened
/// and read again (a file that cannot be opened, or that changed since it
/// was checked, aborts before any write), and only then is each file
/// truncated and rewritten in place, through the handle already open. Writing in place keeps the file's inode, owner,
/// permissions, links and, for a symlink, the link itself. A write that
/// still fails (a full disk, an I/O error) can leave that file truncated or
/// partly written: the error says so and names the files already written.
fn write_files(edits: Vec<(&Path, &str, Vec<Update>)>) -> Result<usize> {
    let mut contents = Vec::new();
    for (path, content, updates) in edits {
        if !updates.is_empty() {
            let new_content = patch::apply_updates(content, &updates)
                .with_context(|| format!("{}", path.display()))?;
            contents.push((path, content, new_content));
        }
    }
    let mut opened = contents
        .iter()
        .map(|(path, checked, content)| {
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .with_context(|| format!("{}: could not write", path.display()))?;
            // The size from the metadata, then that many bytes: a device
            // (size 0) is never read without end.
            let mut current = Vec::new();
            let size = file
                .metadata()
                .and_then(|metadata| {
                    (&mut file).take(metadata.len()).read_to_end(&mut current)?;
                    Ok(metadata.len())
                })
                .with_context(|| format!("{}: could not read it again", path.display()))?;
            if size != checked.len() as u64 || current != checked.as_bytes() {
                bail!(
                    "{}: changed since it was checked; no file was written, run again",
                    path.display()
                );
            }
            Ok((*path, file, content))
        })
        .collect::<Result<Vec<_>>>()?;
    for (index, (path, file, content)) in opened.iter_mut().enumerate() {
        if let Err(error) = file
            .rewind()
            .and_then(|()| file.set_len(0))
            .and_then(|()| file.write_all(content.as_bytes()))
        {
            let written: Vec<String> = contents[..index]
                .iter()
                .map(|(path, _, _)| path.display().to_string())
                .collect();
            let written = if written.is_empty() {
                "no other file was written".to_string()
            } else {
                format!("already written: {}", written.join(", "))
            };
            let path = path.display();
            bail!("{path}: could not write: {error}; {path} may be partially written; {written}");
        }
    }
    Ok(contents.len())
}

/// Runs `check` or `update`. Problems are printed before the diff; the exit
/// code says whether there were any. A source with a problem has no update,
/// so `update` leaves it as it is and still writes the others.
fn run(selection: &Selection, mode: Mode, color: ColorMode) -> Result<ExitCode> {
    let (file_results, found_problem) = check_files(selection)?;
    let diffs: Vec<FileDiff> = file_results.iter().map(FileDiff::from_result).collect();

    if mode != Mode::UpdateInteractively {
        let color = use_color(color, &io::stdout());
        for diff in &diffs {
            if let Some(text) = render(diff, color) {
                println!("{text}");
            }
        }
    }
    let exit_code = if found_problem {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    };

    let selected: Vec<Vec<Update>> = match mode {
        Mode::Check => return Ok(exit_code),
        Mode::Update => file_results.iter().map(FileResult::all_updates).collect(),
        Mode::UpdateInteractively => interactive::select(&diffs, use_color(color, &io::stderr()))
            .context("interactive prompt failed")?,
    };
    let edits = file_results
        .iter()
        .zip(selected)
        .map(|(fr, updates)| (fr.file_path.as_path(), fr.content.as_str(), updates))
        .collect();
    let written = write_files(edits)?;
    if written > 0 {
        eprintln!("Updated {written} file(s).");
    }
    if found_problem {
        eprintln!("Error: not everything was updated; see the errors above.");
    }
    Ok(exit_code)
}

/// Prints an error, its text sanitized: it can carry text from the checked
/// files, their paths and remotes (URLs, refs, `git` output).
fn report_error(message: impl std::fmt::Display) {
    eprintln!("Error: {}", sanitize(&message.to_string()));
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match &cli.command {
        Command::Check(selection) => run(selection, Mode::Check, cli.color),
        Command::Update {
            selection,
            interactive,
        } => {
            let mode = if *interactive {
                Mode::UpdateInteractively
            } else {
                Mode::Update
            };
            run(selection, mode, cli.color)
        }
        Command::Completions { shell } => {
            clap_complete::generate(
                *shell,
                &mut Cli::command(),
                "nix-update-git",
                &mut io::stdout(),
            );
            Ok(ExitCode::SUCCESS)
        }
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            report_error(format!("{e:#}"));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nix_update_git::parser::TextRange;

    fn replace_start(content: &str) -> Vec<Update> {
        vec![Update::string_literal(
            "o",
            "k",
            content,
            TextRange { start: 0, end: 0 },
        )]
    }

    // `/dev/full` exists only on Linux.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_write_names_the_files_already_written() {
        let dir = tempfile::tempdir().unwrap();
        let written = dir.path().join("written.nix");
        fs::write(&written, "{ }").unwrap();
        // `/dev/full` opens for writing and has size 0, but cannot be
        // truncated or written.
        let full = Path::new("/dev/full");
        let error = write_files(vec![
            (written.as_path(), "{ }", replace_start("a")),
            (full, "", replace_start("b")),
        ])
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.starts_with("/dev/full: could not write: "),
            "{message}"
        );
        assert!(
            message.contains("/dev/full may be partially written; already written: "),
            "{message}"
        );
        assert!(message.contains("written.nix"), "{message}");
        assert_eq!(fs::read_to_string(&written).unwrap(), "\"a\"{ }");
    }

    #[test]
    fn a_file_changed_since_it_was_checked_stops_every_write() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.nix");
        let changed = dir.path().join("changed.nix");
        fs::write(&first, "{ }").unwrap();
        fs::write(&changed, "{ x = 1; }").unwrap();
        let error = write_files(vec![
            (first.as_path(), "{ }", replace_start("a")),
            (changed.as_path(), "{ }", replace_start("b")),
        ])
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("changed.nix: changed since it was checked"),
            "{error:#}"
        );
        assert_eq!(fs::read_to_string(&first).unwrap(), "{ }");
        assert_eq!(fs::read_to_string(&changed).unwrap(), "{ x = 1; }");
    }

    #[test]
    fn a_shorter_new_content_leaves_no_old_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.nix");
        fs::write(&path, "abcdef").unwrap();
        let shorten = vec![Update::string_literal(
            "f",
            "k",
            "x",
            TextRange { start: 0, end: 6 },
        )];
        write_files(vec![(path.as_path(), "abcdef", shorten)]).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "\"x\"");
    }
}
