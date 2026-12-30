//! The hashes of a package's dependencies, as the lockfile of its source
//! names them: nixpkgs' `cargoHash` and `npmDepsHash`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use nix_prefetch_git::nar::hash_path;
use nix_prefetch_git::{NarHash, PrefetchArgs};
use rayon::prelude::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::utils::download::{download, download_if_found};

/// How many files are downloaded at once: `MAX_WORKERS` of nixpkgs'
/// `fetch-cargo-vendor-util.py`.
const DOWNLOADS: usize = 5;

/// `cargoHash` for the `Cargo.lock` in the directory `lock_dir` of the
/// unpacked source `source`.
///
/// It hashes what nixpkgs' `fetch-cargo-vendor-util.py create-vendor-staging`
/// (`pkgs/build-support/rust`) writes: the lockfile, the crate tarballs and
/// the git checkouts.
///
/// # Errors
///
/// Returns an error if the lockfile cannot be read, names a registry other
/// than crates.io, or names something that cannot be fetched.
pub fn cargo_deps_hash(source: &Path, lock_dir: &str) -> Result<NarHash> {
    let lockfile = lockfile_in(source, lock_dir, &["Cargo.lock"])?;
    let out = tempfile::tempdir()?;
    stage_cargo_deps(&lockfile, &download, out.path())?;
    Ok(hash_path(out.path())?)
}

/// Writes to `out` what `create-vendor-staging` does for `lockfile`, with
/// the crates as `fetch` downloads them.
fn stage_cargo_deps(
    lockfile: &Path,
    fetch: &(dyn Fn(&str) -> Result<Vec<u8>> + Sync),
    out: &Path,
) -> Result<()> {
    let text = fs::read_to_string(lockfile).context("could not read Cargo.lock")?;
    let dependencies = CargoDependencies::parse(&text)?;
    // Keeps the file's mode, as `shutil.copy` does.
    fs::copy(lockfile, out.join("Cargo.lock"))?;
    for git in &dependencies.git {
        let checkout = nix_prefetch_git::checkout(&git.checkout_args())
            .map_err(|e| anyhow!("could not check out {}: {e}", git.url))?;
        let dir = out.join("git");
        fs::create_dir_all(&dir)?;
        fs::rename(checkout.path(), dir.join(&git.commit))?;
    }
    if !dependencies.crates.is_empty() {
        let dir = out.join("tarballs");
        fs::create_dir(&dir)?;
        in_download_pool(|| {
            dependencies.crates.par_iter().try_for_each(|krate| {
                fs::write(dir.join(krate.file_name()), krate.fetch(fetch)?).map_err(Into::into)
            })
        })?;
    }
    Ok(())
}

/// `npmDepsHash`: the hash of what nixpkgs' `fetchNpmDeps` outputs for the
/// lockfile in the directory `lock_dir` of the unpacked source `source`.
///
/// # Errors
///
/// Returns an error if the lockfile cannot be read or names something that
/// cannot be fetched.
pub fn npm_deps_hash(
    source: &Path,
    lock_dir: &str,
    options: &prefetch_npm_deps::Options,
) -> Result<NarHash> {
    // `fetchNpmDeps` (`prefetch-npm-deps/default.nix`) prefers the first.
    let lockfile = lockfile_in(
        source,
        lock_dir,
        &["npm-shrinkwrap.json", "package-lock.json"],
    )?;
    let text = fs::read_to_string(&lockfile)
        .with_context(|| format!("could not read {}", lockfile.display()))?;
    let out = tempfile::tempdir()?;
    in_download_pool(|| {
        prefetch_npm_deps::prefetch(
            &text,
            options,
            &|url| download_if_found(url.as_str()),
            out.path(),
        )
    })?;
    Ok(hash_path(out.path())?)
}

/// Runs `work` on a rayon pool of its own, from a thread of no pool. A run
/// answers each question once under a lock (`remote::answer_once`), and a
/// rayon thread waiting for parallel work takes up other work of its pool: on
/// the pool checking files that could be a file asking the same question,
/// which would wait for itself.
fn in_download_pool<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(DOWNLOADS)
        .build()?;
    std::thread::scope(|scope| scope.spawn(|| pool.install(work)).join())
        .map_err(|_| anyhow!("fetching the dependencies panicked"))?
}

/// The first of the files `names` in the directory `dir` of `source`. The
/// source is someone else's, so a symlink out of it is refused.
fn lockfile_in(source: &Path, dir: &str, names: &[&str]) -> Result<PathBuf> {
    let path = names
        .iter()
        .map(|name| source.join(dir).join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| anyhow!("the source has no {} in {dir:?}", names.join(" or ")))?;
    ensure!(
        path.canonicalize()?.starts_with(source.canonicalize()?),
        "the lockfile is outside the source"
    );
    Ok(path)
}

/// The packages of a `Cargo.lock` that are fetched.
#[derive(Debug, PartialEq, Eq)]
struct CargoDependencies {
    crates: Vec<Crate>,
    /// Each commit once: two selectors may lock the same one.
    git: Vec<GitDependency>,
}

/// A crate of crates.io.
#[derive(Debug, PartialEq, Eq)]
struct Crate {
    name: String,
    version: String,
    /// SHA-256 of the tarball, in lowercase hex.
    checksum: String,
}

#[derive(Debug, PartialEq, Eq)]
struct GitDependency {
    url: String,
    commit: String,
}

/// How a lockfile names crates.io, by its git and its sparse index.
const CRATES_IO: [&str; 2] = [
    "registry+https://github.com/rust-lang/crates.io-index",
    "sparse+https://index.crates.io/",
];

impl CargoDependencies {
    fn parse(lockfile: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Lockfile {
            package: Vec<Package>,
            /// Where version 1 keeps the checksums.
            #[serde(default)]
            metadata: HashMap<String, String>,
        }
        #[derive(Deserialize)]
        struct Package {
            name: String,
            version: String,
            source: Option<String>,
            checksum: Option<String>,
        }

        let lockfile: Lockfile = toml::from_str(lockfile).context("could not read Cargo.lock")?;
        let mut crates = Vec::new();
        let mut git = Vec::new();
        let mut commits = HashSet::new();
        for package in lockfile.package {
            let Package {
                name,
                version,
                source,
                checksum,
            } = package;
            // A package without a source is part of the source itself.
            let Some(source) = source else { continue };
            if let Some(source) = source.strip_prefix("git+") {
                let dependency = GitDependency::parse(source)?;
                if commits.insert(dependency.commit.clone()) {
                    git.push(dependency);
                }
            } else if CRATES_IO.contains(&source.as_str()) {
                let checksum = checksum
                    .or_else(|| {
                        let key = format!("checksum {name} {version} ({source})");
                        lockfile.metadata.get(&key).cloned()
                    })
                    .ok_or_else(|| anyhow!("Cargo.lock has no checksum for {name} {version}"))?;
                // Both name a file here and a part of a URL.
                for part in [&name, &version] {
                    ensure!(
                        part.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b)),
                        "Cargo.lock names a crate {name:?} {version:?}"
                    );
                }
                crates.push(Crate {
                    name,
                    version,
                    checksum,
                });
            } else {
                bail!("{name} comes from {source}, and only crates.io and git are supported");
            }
        }
        Ok(Self { crates, git })
    }
}

impl Crate {
    fn file_name(&self) -> String {
        format!("{}-{}.tar.gz", self.name, self.version)
    }

    /// The tarball, as `fetch` downloads it.
    fn fetch(&self, fetch: &dyn Fn(&str) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
        let Self {
            name,
            version,
            checksum,
        } = self;
        let url = format!("https://static.crates.io/crates/{name}/{version}/download");
        let tarball = fetch(&url)?;
        ensure!(
            format!("{:x}", Sha256::digest(&tarball)) == *checksum,
            "{url} does not match its checksum in Cargo.lock"
        );
        Ok(tarball)
    }
}

impl GitDependency {
    /// Reads `<url>[?<selector>]#<commit>`, a source without its `git+`.
    fn parse(source: &str) -> Result<Self> {
        source
            .rsplit_once('#')
            .map(|(url, commit)| Self {
                url: url.split_once('?').map_or(url, |(url, _)| url).to_string(),
                commit: commit.to_string(),
            })
            // The commit names a directory, too.
            .filter(|git| {
                !git.commit.is_empty()
                    && git
                        .commit
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
            .ok_or_else(|| anyhow!("Cargo.lock names the git source {source:?}, without a commit"))
    }

    /// `nix-prefetch-git --fetch-submodules --url URL --rev COMMIT`.
    fn checkout_args(&self) -> PrefetchArgs {
        PrefetchArgs {
            url: self.url.clone(),
            rev: self.commit.clone(),
            fetch_submodules: true,
            deep_clone: false,
            leave_dot_git: None,
            fetch_lfs: false,
            branch_name: None,
            root_dir: None,
            sparse_checkout: Vec::new(),
            non_cone_mode: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "1111111111111111111111111111111111111111";

    #[test]
    fn crates_and_git_commits_are_read_and_local_packages_left_out() {
        let lock = format!(
            r#"version = 4
[[package]]
name = "local"
version = "0.1.0"

[[package]]
name = "anyhow"
version = "1.0.0+x"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "ab"

[[package]]
name = "g"
version = "0.1.0"
source = "git+https://e.org/g?branch=a%2Fb#{COMMIT}"

[[package]]
name = "h"
version = "0.1.0"
source = "git+https://e.org/g#{COMMIT}"
"#
        );
        assert_eq!(
            CargoDependencies::parse(&lock).unwrap(),
            CargoDependencies {
                crates: vec![Crate {
                    name: "anyhow".to_string(),
                    version: "1.0.0+x".to_string(),
                    checksum: "ab".to_string(),
                }],
                git: vec![GitDependency {
                    url: "https://e.org/g".to_string(),
                    commit: COMMIT.to_string(),
                }],
            }
        );
    }

    #[test]
    fn a_version_1_lockfile_keeps_its_checksums_in_metadata() {
        let source = CRATES_IO[0];
        let lock = format!(
            "[[package]]\nname = \"a\"\nversion = \"1.0.0\"\nsource = \"{source}\"\n\
             [metadata]\n\"checksum a 1.0.0 ({source})\" = \"cd\"\n"
        );
        assert_eq!(
            CargoDependencies::parse(&lock).unwrap().crates[0].checksum,
            "cd"
        );
    }

    #[test]
    fn a_lockfile_cannot_name_paths_or_other_registries() {
        for (name, source) in [
            ("../x", CRATES_IO[0]),
            ("x", "registry+https://e.org/index"),
            ("x", "git+https://e.org/g#../../x"),
            ("x", "git+https://e.org/g"),
        ] {
            let lock = format!(
                "[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"\nsource = \"{source}\"\nchecksum = \"ab\"\n"
            );
            assert!(CargoDependencies::parse(&lock).is_err(), "{name} {source}");
        }
    }

    #[test]
    fn the_lockfile_the_crates_and_the_git_checkouts_are_staged() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
                .args([
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .arg("-C")
                .args([&repo])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        fs::create_dir(&repo).unwrap();
        git(&["init", "-q"]);
        fs::write(repo.join("lib.rs"), "").unwrap();
        git(&["add", "lib.rs"]);
        git(&["commit", "-q", "-m", "m"]);
        let commit = git(&["rev-parse", "HEAD"]);

        let lockfile = dir.path().join("Cargo.lock");
        let write_lockfile = |tarball: &[u8]| {
            let (source, checksum) = (CRATES_IO[0], Sha256::digest(tarball));
            let text = format!(
                "[[package]]\nname = \"a\"\nversion = \"1.0.0\"\nsource = \"{source}\"\n\
                 checksum = \"{checksum:x}\"\n\
                 [[package]]\nname = \"g\"\nversion = \"1.0.0\"\n\
                 source = \"git+file://{}#{commit}\"\n",
                repo.display()
            );
            fs::write(&lockfile, text).unwrap();
        };
        let fetch = |url: &str| {
            assert_eq!(url, "https://static.crates.io/crates/a/1.0.0/download");
            Ok(b"tarball".to_vec())
        };

        write_lockfile(b"tarball");
        let out = tempfile::tempdir().unwrap();
        stage_cargo_deps(&lockfile, &fetch, out.path()).unwrap();
        assert!(out.path().join("Cargo.lock").is_file());
        assert!(
            out.path()
                .join("git")
                .join(&commit)
                .join("lib.rs")
                .is_file()
        );
        assert_eq!(
            fs::read(out.path().join("tarballs/a-1.0.0.tar.gz")).unwrap(),
            b"tarball"
        );
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 3);

        write_lockfile(b"other");
        let out = tempfile::tempdir().unwrap();
        assert!(stage_cargo_deps(&lockfile, &fetch, out.path()).is_err());
    }

    #[test]
    fn a_lockfile_outside_the_source_is_refused() {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("Cargo.lock"), "").unwrap();
        let source = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("Cargo.lock"),
            source.path().join("Cargo.lock"),
        )
        .unwrap();
        assert!(lockfile_in(source.path(), "", &["Cargo.lock"]).is_err());
        assert!(lockfile_in(source.path(), "sub", &["Cargo.lock"]).is_err());
    }
}
