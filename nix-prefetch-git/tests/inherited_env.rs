//! Git variables inherited from the caller's environment (a user's
//! `XDG_CONFIG_HOME`, `GIT_TEMPLATE_DIR`, `GIT_LFS_SKIP_SMUDGE` or
//! `GIT_ATTR_SOURCE`, a hook's
//! `GIT_DIR` and `GIT_INDEX_FILE`) change neither the checkout nor the caller's
//! repository. This file holds one test because it sets process-wide
//! environment variables.

use std::path::Path;
use std::process::Command;

use nix_prefetch_git::{LOCAL_GIT_ENV, PrefetchArgs, prefetch};
use tempfile::TempDir;

/// Runs git in `dir` without a caller's `LOCAL_GIT_ENV` (`cargo test` from
/// a git hook).
fn run_git(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    for name in LOCAL_GIT_ENV {
        command.env_remove(name);
    }
    let output = command
        .current_dir(dir)
        .args(["-c", "user.name=test", "-c", "user.email=test@example.org"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn repo_with_commit(file: &str) -> TempDir {
    let repo = TempDir::new().unwrap();
    std::fs::write(repo.path().join("file"), file).unwrap();
    run_git(repo.path(), &["init", "--initial-branch=main"]);
    run_git(repo.path(), &["add", "-A"]);
    run_git(repo.path(), &["commit", "-m", "init"]);
    repo
}

/// A repository whose `big.bin` is stored with git-lfs, its objects in its
/// own `.git/lfs`, where a `file://` clone fetches them.
fn lfs_repo() -> TempDir {
    let repo = TempDir::new().unwrap();
    run_git(repo.path(), &["init", "--initial-branch=main"]);
    run_git(repo.path(), &["lfs", "install", "--local", "--skip-repo"]);
    run_git(repo.path(), &["lfs", "track", "*.bin"]);
    std::fs::write(repo.path().join("big.bin"), "content kept by git-lfs\n").unwrap();
    std::fs::write(repo.path().join("file"), "a\nb\n").unwrap();
    run_git(repo.path(), &["add", "-A"]);
    run_git(repo.path(), &["commit", "-m", "init"]);
    repo
}

#[test]
fn inherited_git_variables_reach_neither_the_checkout_nor_the_callers_repository() {
    let upstream = lfs_repo();
    let args = PrefetchArgs {
        url: format!("file://{}", upstream.path().display()),
        rev: "refs/heads/main".to_string(),
        fetch_submodules: false,
        deep_clone: false,
        leave_dot_git: None,
        fetch_lfs: true,
        branch_name: None,
        root_dir: None,
        sparse_checkout: vec![],
        non_cone_mode: false,
    };
    let clean = prefetch(&args).unwrap();
    let pointers = prefetch(&PrefetchArgs {
        fetch_lfs: false,
        ..args.clone()
    })
    .unwrap();
    assert_ne!(clean.hash, pointers.hash, "the LFS content is checked out");

    let caller = repo_with_commit("caller\n");
    let caller_config = std::fs::read(caller.path().join(".git/config")).unwrap();
    let caller_head = run_git(caller.path(), &["symbolic-ref", "HEAD"]);
    let xdg = TempDir::new().unwrap();
    std::fs::create_dir(xdg.path().join("git")).unwrap();
    std::fs::write(xdg.path().join("git/config"), "[core]\n\tautocrlf = true\n").unwrap();
    let global = xdg.path().join("git/config");
    let template = TempDir::new().unwrap();
    std::fs::write(
        template.path().join("config"),
        "[core]\n\tautocrlf = true\n",
    )
    .unwrap();
    std::fs::create_dir(template.path().join("hooks")).unwrap();
    let hook = template.path().join("hooks/post-checkout");
    std::fs::write(&hook, "#!/bin/sh\ntouch from-template-hook\n").unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    // SAFETY: this test binary runs no other test that reads the environment.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", xdg.path());
        std::env::set_var("GIT_CONFIG_GLOBAL", &global);
        std::env::set_var("GIT_CONFIG_COUNT", "1");
        std::env::set_var("GIT_CONFIG_KEY_0", "core.autocrlf");
        std::env::set_var("GIT_CONFIG_VALUE_0", "true");
        std::env::set_var("GIT_DIR", caller.path().join(".git"));
        std::env::set_var("GIT_WORK_TREE", caller.path());
        std::env::set_var("GIT_INDEX_FILE", caller.path().join(".git/index"));
        std::env::set_var("GIT_TEMPLATE_DIR", template.path());
        std::env::set_var("GIT_DEFAULT_HASH", "sha256");
        std::env::set_var("GIT_DEFAULT_REF_FORMAT", "reftable");
        std::env::set_var("GIT_LFS_SKIP_SMUDGE", "1");
        std::env::set_var("GIT_ATTR_SOURCE", "refs/heads/no-such-branch");
    }
    let inherited = prefetch(&args);
    // SAFETY: as above.
    unsafe {
        for name in [
            "XDG_CONFIG_HOME",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_VALUE_0",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_TEMPLATE_DIR",
            "GIT_DEFAULT_HASH",
            "GIT_DEFAULT_REF_FORMAT",
            "GIT_LFS_SKIP_SMUDGE",
            "GIT_ATTR_SOURCE",
        ] {
            std::env::remove_var(name);
        }
    }

    let inherited = inherited.unwrap();
    assert_eq!(inherited.hash, clean.hash);
    assert_eq!(inherited.rev, clean.rev);
    assert_eq!(
        std::fs::read(caller.path().join(".git/config")).unwrap(),
        caller_config
    );
    assert_eq!(
        run_git(caller.path(), &["symbolic-ref", "HEAD"]),
        caller_head
    );
    assert_eq!(run_git(caller.path(), &["status", "--porcelain"]), "");
}
