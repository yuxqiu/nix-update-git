//! Running git: every invocation of this crate goes through here.

use std::path::Path;
use std::process::{Command, Stdio};

use tempfile::TempDir;

use crate::{Error, Result};

/// The variables git itself treats as local to one repository.
///
/// The list is the output of `git rev-parse --local-env-vars` (git 2.56.1).
/// Inherited from a caller (a git hook exports `GIT_DIR` and `GIT_INDEX_FILE`), they would
/// point git at the caller's repository or add its config. [`git_command`]
/// passes no such variable anyway; this list is for callers that run git
/// with the rest of the user's environment (`git ls-remote`, tests).
pub const LOCAL_GIT_ENV: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

/// The only inherited variables git sees.
///
/// nixpkgs' builder sees only `fetchgit`'s `impureEnvVars`
/// (`pkgs/build-support/fetchgit/default.nix`): of those, git and the
/// libraries it links read the proxy variables and `NIX_SSL_CERT_FILE`
/// (`lib.fetchers.proxyImpureEnvVars`; nixpkgs' OpenSSL reads the latter,
/// `pkgs/development/libraries/openssl/3.0/nix-ssl-cert-file.patch`),
/// `GIT_PROXY_COMMAND` and `SOCKS_SERVER`. A run outside the sandbox also
/// needs `PATH` (git and git-lfs) and `TMPDIR`, and may reach the remote in
/// ways the sandbox cannot: through CA certificates a host names as a file
/// or directory (OpenSSL's `SSL_CERT_FILE` and `SSL_CERT_DIR`, git's
/// `GIT_SSL_CAINFO` and `GIT_SSL_CAPATH`), with a TLS client certificate
/// (git's `GIT_SSL_CERT`, `GIT_SSL_CERT_TYPE`, `GIT_SSL_KEY`,
/// `GIT_SSL_KEY_TYPE`, `GIT_SSL_CERT_PASSWORD_PROTECTED`, git-config(1)),
/// over ssh for an `ssh://` URL (`SSH_AUTH_SOCK`, `GIT_SSH_COMMAND`,
/// `GIT_SSH`, `GIT_SSH_VARIANT`), or with Kerberos (`KRB5CCNAME`). None of these changes what a checkout
/// contains. Every other variable (user config, templates, `git init`
/// defaults, `GIT_LFS_SKIP_SMUDGE`, a hook's `GIT_DIR`) is left out, so
/// none changes the hash; so is `GIT_SSL_NO_VERIFY`, which turns off
/// certificate checks. Of the builder's other variables, git reads none:
/// `NIX_GIT_SSL_CAINFO` and `FETCHGIT_HTTP_PROXIES` are read by nixpkgs'
/// `nix-prefetch-git` script only (its `GIT_SSL_CAINFO=` line is not
/// exported), and `netrcImpureEnvVars` is empty unless a call names some
/// for its `netrcPhase`.
const PASSED_ENV: &[&str] = &[
    "http_proxy",
    "https_proxy",
    "ftp_proxy",
    "all_proxy",
    "no_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "FTP_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "NIX_SSL_CERT_FILE",
    "GIT_PROXY_COMMAND",
    "SOCKS_SERVER",
    "PATH",
    "TMPDIR",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "GIT_SSL_CAINFO",
    "GIT_SSL_CAPATH",
    "GIT_SSL_CERT",
    "GIT_SSL_CERT_TYPE",
    "GIT_SSL_KEY",
    "GIT_SSL_KEY_TYPE",
    "GIT_SSL_CERT_PASSWORD_PROTECTED",
    "SSH_AUTH_SOCK",
    "GIT_SSH_COMMAND",
    "GIT_SSH",
    "GIT_SSH_VARIANT",
    "KRB5CCNAME",
];

/// The config nixpkgs' `nix-prefetch-git` gives every git call and its
/// children through `GIT_CONFIG_COUNT`: no maintenance or auto-gc, whose
/// detached processes race the `.git` removal
/// (<https://github.com/NixOS/nixpkgs/issues/524215>).
const NIXPKGS_GIT_CONFIG: &[(&str, &str)] = &[
    ("maintenance.auto", "false"),
    ("gc.auto", "0"),
    ("gc.autoDetach", "false"),
];

/// A git command run in `dir` as nixpkgs' builder runs git.
///
/// It works on the repository in `dir` only, with `HOME` at the empty
/// `home_dir`, no system config or attributes (`GIT_CONFIG_NOSYSTEM`,
/// `GIT_ATTR_NOSYSTEM`), no inherited variable but [`PASSED_ENV`],
/// [`NIXPKGS_GIT_CONFIG`] set, and never a credential prompt
/// (`GIT_TERMINAL_PROMPT=0`). Every git invocation of this crate starts
/// here.
pub fn git_command(dir: &Path, home_dir: &TempDir) -> Command {
    let mut command = Command::new("git");
    command.env_clear();
    for name in PASSED_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .current_dir(dir)
        .env("HOME", home_dir.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_COUNT", NIXPKGS_GIT_CONFIG.len().to_string());
    for (n, (key, value)) in NIXPKGS_GIT_CONFIG.iter().enumerate() {
        command
            .env(format!("GIT_CONFIG_KEY_{n}"), key)
            .env(format!("GIT_CONFIG_VALUE_{n}"), value);
    }
    command
}

/// Check that `git` is available on `$PATH`.
pub fn ensure_git_available(home_dir: &TempDir) -> Result<()> {
    let status = git_command(home_dir.path(), home_dir)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(Error::GitUnavailable)?;
    if !status.success() {
        return Err(Error::GitUnavailable(std::io::Error::other(
            "git --version returned non-zero",
        )));
    }
    Ok(())
}

/// Run a git command in `dir`. Returns an error if the command fails.
pub fn git(dir: &Path, home_dir: &TempDir, args: &[&str]) -> Result<()> {
    git_output(dir, home_dir, args).map(drop)
}

/// Like [`git`], but returns `false` on failure instead of bailing.
pub fn git_quiet(dir: &Path, home_dir: &TempDir, args: &[&str]) -> bool {
    git_command(dir, home_dir)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Run a git command and capture its stdout.
pub fn git_output(dir: &Path, home_dir: &TempDir, args: &[&str]) -> Result<String> {
    let output = git_command(dir, home_dir)
        .args(args)
        .output()
        .map_err(Error::Io)?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::GitFailed {
            command: args.join(" "),
            directory: dir.display().to_string(),
            stderr: stderr.trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}
