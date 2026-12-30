use anyhow::{Context, anyhow, bail};
use lock::UrlOrString;
use rayon::prelude::*;
use serde_json::{Map, Value};
use std::{
    fs::{self, Permissions},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};
use tempfile::{TempDir, tempdir};
use url::Url;

use crate::Fetch;

pub mod lock;

pub fn lockfile(
    content: &str,
    force_git_deps: bool,
    force_empty_cache: bool,
    fetch: &Fetch,
) -> anyhow::Result<Vec<Package>> {
    let mut packages = lock::packages(content)
        .context("failed to extract packages from lockfile")?
        .into_par_iter()
        .filter_map(|p| {
            let n = p.name.clone().unwrap();

            Package::from_lock(p, fetch)
                .with_context(|| format!("failed to parse data for {n}"))
                .transpose()
        })
        .collect::<anyhow::Result<Vec<_>>>()?;

    if packages.is_empty() && !force_empty_cache {
        bail!(
            "No cacheable dependencies were found. Please inspect the upstream `package-lock.json` file and ensure that remote dependencies have `resolved` URLs and `integrity` hashes. If the lockfile is missing this data, attempt to get upstream to fix it via a tool like <https://github.com/jeslie0/npm-lockfile-fix>. If generating an empty cache is intentional and you would like to do it anyways, set `forceEmptyCache = true`."
        );
    }

    let mut new = Vec::new();

    for pkg in packages
        .iter()
        .filter(|p| matches!(p.specifics, Specifics::Git { .. }))
    {
        let dir = match &pkg.specifics {
            Specifics::Git { workdir } => workdir,
            Specifics::Registry { .. } => unimplemented!(),
        };

        let path = dir.path().join("package");

        let lockfile_contents = read_inside(&path, "package-lock.json");

        let mut package_json: Map<String, Value> =
            serde_json::from_str(&read_inside(&path, "package.json")?)?;

        if let Some(scripts) = package_json
            .get_mut("scripts")
            .and_then(Value::as_object_mut)
        {
            // https://github.com/npm/pacote/blob/272edc1bac06991fc5f95d06342334bbacfbaa4b/lib/git.js#L166-L172
            for typ in [
                "postinstall",
                "build",
                "preinstall",
                "install",
                "prepack",
                "prepare",
            ] {
                if scripts.contains_key(typ) && lockfile_contents.is_err() && !force_git_deps {
                    bail!(
                        "Git dependency {} contains install scripts, but has no lockfile, which is something that will probably break. Open an issue if you can't feasibly patch this dependency out, and we'll come up with a workaround.\nIf you'd like to attempt to try to use this dependency anyways, set `forceGitDeps = true`.",
                        pkg.name
                    );
                }
            }
        }

        if let Ok(lockfile_contents) = lockfile_contents {
            new.append(&mut lockfile(
                &lockfile_contents,
                force_git_deps,
                // force_empty_cache is turned on here since recursively parsed lockfiles should be
                // allowed to have an empty cache without erroring by default
                true,
                fetch,
            )?);
        }
    }

    packages.append(&mut new);

    packages.par_sort_by(|x, y| {
        x.url
            .partial_cmp(&y.url)
            .expect("resolved should be comparable")
    });

    packages.dedup_by(|x, y| x.url == y.url);

    Ok(packages)
}

#[derive(Debug)]
pub struct Package {
    pub name: String,
    pub version: Option<String>,
    pub url: Url,
    specifics: Specifics,
}

#[derive(Debug)]
enum Specifics {
    Registry { integrity: lock::Hash },
    Git { workdir: TempDir },
}

impl Package {
    fn from_lock(pkg: lock::Package, fetch: &Fetch) -> anyhow::Result<Option<Package>> {
        let mut resolved = match pkg
            .resolved
            .expect("at this point, packages should have URLs")
        {
            UrlOrString::Url(u) => u,
            UrlOrString::String(_) => panic!("at this point, all packages should have URLs"),
        };

        if resolved.scheme() == "file" {
            return Ok(None);
        }

        let specifics = match get_hosted_git_url(&resolved)? {
            Some(hosted) => {
                let body = fetch_existing(fetch, &hosted)?;

                let workdir = tempdir()?;

                let tar_path = workdir.path().join("package");

                fs::create_dir(&tar_path)?;
                // The modes are packed again by `tarball`, so they must be
                // those of a Nix build: umask 022 (Nix's `libmain/shared.cc`),
                // and not the archive's own, which tar keeps for root.
                fs::set_permissions(&tar_path, Permissions::from_mode(0o755))?;

                let mut cmd = build_command("sh")
                    .args(["-c", r#"umask 022 && exec tar "$@""#, "sh"])
                    .args(["--extract", "--gzip", "--strip-components=1"])
                    .args(["--no-same-permissions", "-C"])
                    .arg(&tar_path)
                    .stdin(Stdio::piped())
                    .spawn()?;

                cmd.stdin.take().unwrap().write_all(&body)?;

                let exit = cmd.wait()?;

                if !exit.success() {
                    bail!(
                        "failed to extract tarball for {}: tar exited with status code {}",
                        pkg.name.unwrap(),
                        exit.code().unwrap()
                    );
                }

                resolved = hosted;

                Specifics::Git { workdir }
            }
            None => Specifics::Registry {
                integrity: pkg
                    .integrity
                    .and_then(lock::HashCollection::into_best)
                    .ok_or_else(|| anyhow!("{resolved} has no integrity in the lockfile"))?,
            },
        };

        Ok(Some(Package {
            name: pkg.name.unwrap(),
            version: pkg.version,
            url: resolved,
            specifics,
        }))
    }

    pub fn tarball(&self, fetch: &Fetch) -> anyhow::Result<Vec<u8>> {
        match &self.specifics {
            Specifics::Registry { .. } => fetch_existing(fetch, &self.url),
            Specifics::Git { workdir } => {
                let output = build_command("tar")
                    .args([
                        "--sort=name",
                        "--mtime=@0",
                        "--owner=0",
                        "--group=0",
                        "--numeric-owner",
                        "--format=gnu",
                        "-I",
                        "gzip -n -9",
                        "--create",
                        "-C",
                    ])
                    .arg(workdir.path())
                    .arg("package")
                    .output()?;
                if !output.status.success() {
                    bail!(
                        "failed to pack {}: {}",
                        self.name,
                        String::from_utf8_lossy(&output.stderr).trim()
                    );
                }
                Ok(output.stdout)
            }
        }
    }

    pub fn integrity(&self) -> Option<&lock::Hash> {
        match &self.specifics {
            Specifics::Registry { integrity } => Some(integrity),
            Specifics::Git { .. } => None,
        }
    }
}

/// A command that sees no variable of the caller's but `PATH`, as in a Nix
/// build: `TAR_OPTIONS`, `TAPE` and `GZIP` would change what tar writes.
fn build_command(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    command
}

/// The file `name` of `dir`. `dir` is someone else's, so a symlink out of it
/// is an error, as it is in the sandbox of a Nix build, where it leads
/// nowhere.
fn read_inside(dir: &Path, name: &str) -> anyhow::Result<String> {
    let path = dir.join(name).canonicalize()?;
    if !path.starts_with(dir.canonicalize()?) {
        bail!("{name} is outside its package");
    }
    Ok(fs::read_to_string(path)?)
}

fn fetch_existing(fetch: &Fetch, url: &Url) -> anyhow::Result<Vec<u8>> {
    fetch(url)?.ok_or_else(|| anyhow!("{url} does not exist"))
}

#[allow(clippy::case_sensitive_file_extension_comparisons)]
fn get_hosted_git_url(url: &Url) -> anyhow::Result<Option<Url>> {
    if ["git", "git+ssh", "git+https", "ssh"].contains(&url.scheme()) {
        let mut s = url
            .path_segments()
            .ok_or_else(|| anyhow!("bad URL: {url}"))?;

        let mut get_url = || match url.host_str()? {
            "github.com" => {
                let user = s.next()?;
                let mut project = s.next()?;
                let typ = s.next();
                let mut commit = s.next();

                if typ.is_none() {
                    commit = url.fragment();
                } else if typ.is_some() && typ != Some("tree") {
                    return None;
                }

                if project.ends_with(".git") {
                    project = project.strip_suffix(".git")?;
                }

                let commit = commit?;

                Some(
                    Url::parse(&format!(
                        "https://codeload.github.com/{user}/{project}/tar.gz/{commit}"
                    ))
                    .ok()?,
                )
            }
            "bitbucket.org" => {
                let user = s.next()?;
                let mut project = s.next()?;
                let aux = s.next();

                if aux == Some("get") {
                    return None;
                }

                if project.ends_with(".git") {
                    project = project.strip_suffix(".git")?;
                }

                let commit = url.fragment()?;

                Some(
                    Url::parse(&format!(
                        "https://bitbucket.org/{user}/{project}/get/{commit}.tar.gz"
                    ))
                    .ok()?,
                )
            }
            "gitlab.com" => {
                /* let path = &url.path()[1..];

                if path.contains("/~/") || path.contains("/archive.tar.gz") {
                    return None;
                }

                let user = s.next()?;
                let mut project = s.next()?;

                if project.ends_with(".git") {
                    project = project.strip_suffix(".git")?;
                }

                let commit = url.fragment()?;

                Some(
                    Url::parse(&format!(
                    "https://gitlab.com/{user}/{project}/repository/archive.tar.gz?ref={commit}"
                ))
                    .ok()?,
                ) */

                // lmao: https://github.com/npm/hosted-git-info/pull/109
                None
            }
            "git.sr.ht" => {
                let user = s.next()?;
                let mut project = s.next()?;
                let aux = s.next();

                if aux == Some("archive") {
                    return None;
                }

                if project.ends_with(".git") {
                    project = project.strip_suffix(".git")?;
                }

                let commit = url.fragment()?;

                Some(
                    Url::parse(&format!(
                        "https://git.sr.ht/{user}/{project}/archive/{commit}.tar.gz"
                    ))
                    .ok()?,
                )
            }
            _ => None,
        };

        match get_url() {
            Some(u) => Ok(Some(u)),
            None => Err(anyhow!(
                "This lockfile either contains a Git dependency with an unsupported host, or a malformed URL in the lockfile: {url}"
            )),
        }
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::{get_hosted_git_url, read_inside};
    use std::{fs, os::unix::fs::symlink};
    use url::Url;

    #[test]
    fn a_file_is_not_read_through_a_symlink_out_of_its_package() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("package");
        fs::create_dir(&package).unwrap();
        fs::write(dir.path().join("outside"), "x").unwrap();
        fs::write(package.join("inside"), "x").unwrap();
        symlink("../outside", package.join("out")).unwrap();
        symlink("inside", package.join("in")).unwrap();
        assert!(read_inside(&package, "out").is_err());
        assert_eq!(read_inside(&package, "in").unwrap(), "x");
    }

    #[test]
    fn hosted_git_urls() {
        for (input, expected) in [
            (
                "git+ssh://git@github.com/castlabs/electron-releases.git#fc5f78d046e8d7cdeb66345a2633c383ab41f525",
                Some(
                    "https://codeload.github.com/castlabs/electron-releases/tar.gz/fc5f78d046e8d7cdeb66345a2633c383ab41f525",
                ),
            ),
            (
                "git+ssh://bitbucket.org/foo/bar#branch",
                Some("https://bitbucket.org/foo/bar/get/branch.tar.gz"),
            ),
            (
                "git+ssh://git.sr.ht/~foo/bar#branch",
                Some("https://git.sr.ht/~foo/bar/archive/branch.tar.gz"),
            ),
        ] {
            assert_eq!(
                get_hosted_git_url(&Url::parse(input).unwrap()).unwrap(),
                expected.map(|u| Url::parse(u).unwrap())
            );
        }

        assert!(
            get_hosted_git_url(&Url::parse("ssh://git@gitlab.com/foo/bar.git#fix/bug").unwrap())
                .is_err(),
            "GitLab URLs should be marked as invalid (lol)"
        );
    }
}
