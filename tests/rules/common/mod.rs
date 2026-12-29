use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

pub struct TestRepo {
    pub path: PathBuf,
    _dir: TempDir,
}

/// Runs git in `current_dir` without a caller's `LOCAL_GIT_ENV` (`cargo
/// test` from a git hook) or user config.
pub fn run_git(args: &[&str], current_dir: &Path) -> std::process::Output {
    let mut command = std::process::Command::new("git");
    for name in nix_prefetch_git::LOCAL_GIT_ENV {
        command.env_remove(name);
    }
    let output = command
        .args(args)
        .current_dir(current_dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("failed to run git");
    assert!(
        output.status.success(),
        "git {:?} failed in {}: {}",
        args,
        current_dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

impl TestRepo {
    pub fn new(tags: &[&str]) -> Self {
        let dir = TempDir::new().expect("failed to create temp dir");
        let path = dir.path().to_path_buf();

        run_git(&["init"], &path);
        run_git(&["config", "user.email", "test@test.com"], &path);
        run_git(&["config", "user.name", "Test"], &path);
        run_git(&["config", "commit.gpgsign", "false"], &path);
        run_git(&["config", "tag.gpgsign", "false"], &path);

        fs::write(path.join("README.md"), "init").unwrap();
        run_git(&["add", "."], &path);
        run_git(&["commit", "-m", "init"], &path);

        for tag in tags {
            fs::write(path.join("README.md"), format!("commit for {}", tag)).unwrap();
            run_git(&["add", "."], &path);
            run_git(&["commit", "-m", &format!("commit for {}", tag)], &path);
            run_git(&["tag", tag], &path);
        }

        Self { path, _dir: dir }
    }

    pub fn path_str(&self) -> &str {
        self.path.to_str().expect("non-utf8 path")
    }

    pub fn head_sha(&self) -> String {
        let output = run_git(&["rev-parse", "HEAD"], &self.path);
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    pub fn add_commit(&self, content: &str) {
        fs::write(self.path.join("README.md"), content).unwrap();
        run_git(&["add", "."], &self.path);
        run_git(
            &["commit", "-m", &format!("commit: {}", content)],
            &self.path,
        );
    }
}

/// The `nix-update-git` binary built by this crate.
pub fn nix_update_git() -> assert_cmd::Command {
    assert_cmd::Command::cargo_bin("nix-update-git").unwrap()
}

/// A file named `name` holding the given content, alone in a temporary
/// directory that lives as long as the value.
pub struct TestFile {
    pub path: PathBuf,
    _dir: TempDir,
}

impl TestFile {
    pub fn new(name: &str, content: &str) -> Self {
        let dir = TempDir::new().expect("failed to create temp dir");
        let path = dir.path().join(name);
        fs::write(&path, content).unwrap();
        Self { path, _dir: dir }
    }

    /// Runs `nix-update-git check` on the file.
    pub fn check(&self) -> assert_cmd::assert::Assert {
        nix_update_git().arg("check").arg(&self.path).assert()
    }

    /// Runs `nix-update-git update` on the file.
    pub fn update(&self) -> assert_cmd::assert::Assert {
        nix_update_git().arg("update").arg(&self.path).assert()
    }

    /// Runs `nix-update-git update` on the file, requires it to succeed, and
    /// returns what the file holds afterwards.
    pub fn updated(&self) -> String {
        self.update().success();
        self.read()
    }

    pub fn read(&self) -> String {
        fs::read_to_string(&self.path).unwrap()
    }
}
