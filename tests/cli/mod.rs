//! The command line: what each subcommand reads, prints, writes and exits
//! with.

use super::rules::common::{TestRepo, nix_update_git, run_git};
use predicates::prelude::*;
use predicates::str::{contains, is_empty};
use std::fs;
use tempfile::{TempDir, tempdir};

/// A directory holding `name` with a `fetchgit` call pinned at `v1.0.0` of a
/// repository that also has `v2.0.0`.
fn outdated_source(repo: &TestRepo, name: &str) -> (TempDir, std::path::PathBuf, String) {
    let content = format!(
        r#"{{
  src = fetchgit {{
    url = "{}";
    rev = "v1.0.0";
    hash = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
  }};
}}"#,
        repo.path_str()
    );
    let dir = tempdir().unwrap();
    let path = dir.path().join(name);
    fs::write(&path, &content).unwrap();
    (dir, path, content)
}

#[test]
fn check_without_paths_reads_the_current_directory() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (dir, _, _) = outdated_source(&repo, "default.nix");
    nix_update_git()
        .arg("check")
        .current_dir(dir.path())
        .assert()
        .success()
        .stdout(contains("fetchgit.rev"));
}

#[test]
fn check_prints_the_diff_and_writes_nothing() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (_dir, path, content) = outdated_source(&repo, "default.nix");
    nix_update_git()
        .arg("check")
        .arg(&path)
        .assert()
        .success()
        .stdout(contains("+ \"v2.0.0\""))
        .stderr(is_empty());
    assert_eq!(fs::read_to_string(&path).unwrap(), content);
}

#[test]
fn update_writes_the_file_and_reports_on_stderr() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (_dir, path, _) = outdated_source(&repo, "default.nix");
    nix_update_git()
        .arg("update")
        .arg(&path)
        .assert()
        .success()
        .stdout(contains("+ \"v2.0.0\""))
        .stderr(contains("Updated 1 file(s)."));
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("rev = \"v2.0.0\"")
    );
}

#[test]
fn a_named_file_is_read_whatever_its_extension() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (_dir, path, _) = outdated_source(&repo, "sources.txt");
    nix_update_git()
        .arg("check")
        .arg(&path)
        .assert()
        .success()
        .stdout(contains("fetchgit.rev"));
}

#[test]
fn a_missing_path_is_an_error() {
    let dir = tempdir().unwrap();
    nix_update_git()
        .arg("check")
        .arg(dir.path().join("absent.nix"))
        .assert()
        .code(1)
        .stderr(contains("absent.nix: No such file or directory"));
}

#[test]
fn rule_takes_one_value_so_a_path_may_follow_it() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (_dir, path, _) = outdated_source(&repo, "default.nix");
    nix_update_git()
        .args(["check", "--rule", "fetcher"])
        .arg(&path)
        .assert()
        .success()
        .stdout(contains("fetchgit.rev"));
}

#[test]
fn a_rule_not_selected_does_not_run() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (_dir, path, _) = outdated_source(&repo, "default.nix");
    nix_update_git()
        .args(["check", "--rule", "flake"])
        .arg(&path)
        .assert()
        .success()
        .stdout(is_empty());
}

/// A `fetchgit` call of `repo` at `v1.0.0` whose `# follow:` matches nothing.
fn unmatched_follow(repo: &TestRepo) -> String {
    format!(
        r#"fetchgit {{ # follow:regex release-.*
    url = "{}";
    rev = "v1.0.0";
    hash = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
  }}"#,
        repo.path_str()
    )
}

#[test]
fn a_problem_fails_the_run_and_leaves_only_its_source_as_it_is() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (dir, outdated, outdated_content) = outdated_source(&repo, "outdated.nix");
    let unmatched = unmatched_follow(&repo);
    let mixed = dir.path().join("mixed.nix");
    fs::write(&mixed, format!("[ ({unmatched}) ({outdated_content}) ]")).unwrap();
    let broken = dir.path().join("broken.nix");
    fs::write(&broken, "{ a = ; }").unwrap();

    nix_update_git()
        .arg("update")
        .arg(dir.path())
        .assert()
        .code(1)
        .stderr(contains(
            "mixed.nix: '# follow:regex release-.*' matches nothing in",
        ))
        .stderr(contains("broken.nix: could not parse"))
        .stderr(contains("Updated 2 file(s)."))
        .stderr(contains("not everything was updated"));
    assert!(
        fs::read_to_string(&outdated)
            .unwrap()
            .contains("rev = \"v2.0.0\"")
    );
    let mixed = fs::read_to_string(&mixed).unwrap();
    assert!(mixed.contains(&unmatched), "{mixed}");
    assert!(mixed.contains("rev = \"v2.0.0\""), "{mixed}");
    assert_eq!(fs::read_to_string(&broken).unwrap(), "{ a = ; }");
}

#[test]
fn an_interactive_update_with_a_problem_still_asks_about_the_others() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (dir, outdated, _) = outdated_source(&repo, "outdated.nix");
    fs::write(dir.path().join("unmatched.nix"), unmatched_follow(&repo)).unwrap();
    nix_update_git()
        .args(["update", "--interactive"])
        .arg(dir.path())
        .write_stdin("y\n")
        .assert()
        .code(1)
        .stderr(contains("Updated 1 file(s)."));
    assert!(
        fs::read_to_string(&outdated)
            .unwrap()
            .contains("rev = \"v2.0.0\"")
    );
}

#[test]
fn an_unparsable_file_fails_the_run() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("broken.nix");
    fs::write(&path, "{ a = ; }").unwrap();
    nix_update_git()
        .arg("check")
        .arg(&path)
        .assert()
        .code(1)
        .stderr(contains("broken.nix: could not parse"));
}

#[test]
fn the_old_flags_are_gone() {
    let dir = tempdir().unwrap();
    nix_update_git()
        .arg("--update")
        .arg(dir.path())
        .assert()
        .code(2);
}

#[test]
fn completions_print_a_script() {
    for shell in ["bash", "zsh", "fish"] {
        nix_update_git()
            .args(["completions", shell])
            .assert()
            .success()
            .stdout(contains("nix-update-git"));
    }
}

#[test]
fn update_writes_no_file_when_one_cannot_be_written() {
    use std::os::unix::fs::PermissionsExt;
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (dir, writable, content) = outdated_source(&repo, "a.nix");
    let locked = dir.path().join("b.nix");
    fs::write(&locked, &content).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o444)).unwrap();

    nix_update_git()
        .arg("update")
        .arg(&writable)
        .arg(&locked)
        .assert()
        .code(1)
        .stderr(contains("b.nix: could not write"));
    assert_eq!(fs::read_to_string(&writable).unwrap(), content);
    assert_eq!(fs::read_to_string(&locked).unwrap(), content);
}

#[test]
fn update_writes_a_writable_file_in_a_read_only_directory() {
    use std::os::unix::fs::PermissionsExt;
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (dir, path, _) = outdated_source(&repo, "default.nix");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
    let assert = nix_update_git().arg("update").arg(&path).assert();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert.success();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("rev = \"v2.0.0\"")
    );
}

#[test]
fn update_keeps_hard_links() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (dir, path, _) = outdated_source(&repo, "default.nix");
    let link = dir.path().join("link.nix");
    fs::hard_link(&path, &link).unwrap();
    nix_update_git().arg("update").arg(&path).assert().success();
    assert!(
        fs::read_to_string(&link)
            .unwrap()
            .contains("rev = \"v2.0.0\"")
    );
}

#[test]
fn an_unreadable_directory_names_the_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let closed = dir.path().join("closed");
    fs::create_dir(&closed).unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    let assert = nix_update_git()
        .arg("check")
        .arg(closed.join("default.nix"))
        .assert();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
    assert
        .code(1)
        .stderr(contains("default.nix: Permission denied"));
}

#[test]
fn update_through_a_symlink_keeps_the_link_and_its_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (dir, target, _) = outdated_source(&repo, "target.nix");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    let link = dir.path().join("link.nix");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    nix_update_git().arg("update").arg(&link).assert().success();
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::read_to_string(&target)
            .unwrap()
            .contains("rev = \"v2.0.0\"")
    );
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[test]
fn a_file_reached_twice_is_read_once() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (dir, path, _) = outdated_source(&repo, "default.nix");
    let output = nix_update_git()
        .arg("update")
        .arg(dir.path())
        .arg(&path)
        .assert()
        .success()
        .stderr(contains("Updated 1 file(s)."))
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).unwrap();
    assert_eq!(stdout.matches("+ \"v2.0.0\"").count(), 1, "{stdout}");
}

#[test]
fn a_hard_linked_file_is_read_once() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let (dir, path, _) = outdated_source(&repo, "default.nix");
    fs::hard_link(&path, dir.path().join("other.nix")).unwrap();
    nix_update_git()
        .arg("update")
        .arg(dir.path())
        .assert()
        .success()
        .stderr(contains("Updated 1 file(s)."));
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("rev = \"v2.0.0\"")
    );
}

#[test]
fn a_path_that_is_neither_file_nor_directory_says_so() {
    nix_update_git()
        .args(["check", "/dev/null"])
        .assert()
        .code(1)
        .stderr(contains("/dev/null: not a file or directory"));
}

#[test]
fn a_rev_that_git_would_read_as_an_option_is_refused_and_never_run() {
    let repo = TestRepo::new(&["v1.0.0"]);
    let dir = tempdir().unwrap();
    let marker = dir.path().join("PWNED");
    let path = dir.path().join("default.nix");
    fs::write(
        &path,
        format!(
            r#"{{
  src = fetchgit {{
    url = "{}";
    rev = "--upload-pack=touch {};git-upload-pack";
    hash = "";
  }};
}}"#,
            repo.path_str(),
            marker.display()
        ),
    )
    .unwrap();
    nix_update_git()
        .arg("check")
        .arg(&path)
        .assert()
        .code(1)
        .stderr(contains(
            "starts with `-`, so git would read it as an option",
        ));
    assert!(!marker.exists(), "the injected command ran");
}

#[test]
fn an_error_prints_no_terminal_escape_from_the_file() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("escape.nix");
    fs::write(
        &path,
        "{ fetchFromGitHub, s }: fetchFromGitHub { # pin\n  owner = \"o\u{1b}[31m\"; repo = \"r\"; rev = \"v1\"; hash = \"\"; inherit s; fetchSubmodules = s; }\n",
    )
    .unwrap();
    nix_update_git()
        .arg("check")
        .arg(&path)
        .assert()
        .code(1)
        .stderr(contains("github.com/o[31m/r"))
        .stderr(contains("\u{1b}").not());
}

#[test]
fn a_diff_prints_no_terminal_escape_from_a_name_or_path() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let dir = tempdir().unwrap();
    let nested = dir.path().join("d\u{1b}[32mG");
    fs::create_dir(&nested).unwrap();
    fs::write(
        nested.join("flake.nix"),
        format!(
            "{{ inputs.\"x\u{1b}[31mRED\".url = \"git+file://{}?ref=v1.0.0\"; outputs = _: {{ }}; }}\n",
            repo.path_str()
        ),
    )
    .unwrap();
    nix_update_git()
        .arg("check")
        .arg(dir.path())
        .assert()
        .success()
        .stdout(contains("inputs.x[31mRED"))
        .stdout(contains("d[32mG/flake.nix"))
        .stdout(contains("\u{1b}").not());
}

/// A git repository holding an unparsable `broken.nix` in each of
/// `ignored/` (named in its `.gitignore`), `globally/` (named in the
/// global excludes file under the returned home) and `kept/`. The run
/// fails exactly when it reads one of them.
fn repo_with_ignored_files() -> (TempDir, TempDir) {
    let dir = tempdir().unwrap();
    run_git(&["init", "-q"], dir.path());
    fs::write(dir.path().join(".gitignore"), "ignored/\n").unwrap();
    for sub in ["ignored", "globally", "kept"] {
        fs::create_dir(dir.path().join(sub)).unwrap();
        fs::write(dir.path().join(sub).join("broken.nix"), "{ a = ; }").unwrap();
    }
    let home = tempdir().unwrap();
    fs::create_dir_all(home.path().join(".config/git")).unwrap();
    fs::write(home.path().join(".config/git/ignore"), "globally/\n").unwrap();
    (dir, home)
}

/// `nix-update-git check ARGS` with `home` as the user's home, so the
/// global excludes file is the one `repo_with_ignored_files` wrote.
fn check_with_home(home: &TempDir, args: &[&std::path::Path]) -> assert_cmd::assert::Assert {
    nix_update_git()
        .env("HOME", home.path())
        .env_remove("XDG_CONFIG_HOME")
        .arg("check")
        .args(args)
        .assert()
}

#[test]
fn a_directory_search_skips_what_git_ignores() {
    let (dir, home) = repo_with_ignored_files();
    fs::remove_file(dir.path().join("kept/broken.nix")).unwrap();
    fs::write(dir.path().join("kept/default.nix"), "{ }").unwrap();
    check_with_home(&home, &[dir.path()]).success();
}

#[test]
fn a_directory_search_reads_what_git_does_not_ignore() {
    let (dir, home) = repo_with_ignored_files();
    check_with_home(&home, &[dir.path()])
        .code(1)
        .stderr(contains("kept/broken.nix"))
        .stderr(contains("ignored/broken.nix").not())
        .stderr(contains("globally/broken.nix").not());
}

#[test]
fn no_ignore_reads_what_git_ignores() {
    let (dir, home) = repo_with_ignored_files();
    nix_update_git()
        .env("HOME", home.path())
        .env_remove("XDG_CONFIG_HOME")
        .args(["check", "--no-ignore"])
        .arg(dir.path())
        .assert()
        .code(1)
        .stderr(contains("ignored/broken.nix"))
        .stderr(contains("globally/broken.nix"));
}

#[test]
fn a_named_path_is_read_even_when_git_ignores_it() {
    let (dir, home) = repo_with_ignored_files();
    check_with_home(&home, &[&dir.path().join("ignored/broken.nix")])
        .code(1)
        .stderr(contains("ignored/broken.nix"));
    check_with_home(&home, &[&dir.path().join("ignored")])
        .code(1)
        .stderr(contains("ignored/broken.nix"));
}

#[test]
fn a_gitignore_outside_a_git_repository_is_not_read() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join(".gitignore"), "ignored/\n").unwrap();
    fs::create_dir(dir.path().join("ignored")).unwrap();
    fs::write(dir.path().join("ignored/broken.nix"), "{ a = ; }").unwrap();
    nix_update_git()
        .arg("check")
        .arg(dir.path())
        .assert()
        .code(1)
        .stderr(contains("ignored/broken.nix"));
}
