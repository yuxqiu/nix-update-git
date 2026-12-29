use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use nix_prefetch_git::{NarHash, nar::hash_path};

/// What of an unpacked archive is hashed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TarballRoot {
    /// Everything: `fetchzip` with `stripRoot = false`.
    Kept,
    /// `fetchzip`'s `stripRoot`: the one top-level entry; any other number
    /// of entries is an error.
    Stripped,
    /// `builtins.fetchTarball`: a top-level directory that is the only
    /// entry, otherwise everything (checked with Nix 2.35: a single file or
    /// several entries are kept as they are).
    StrippedIfOneDirectory,
}

pub struct TarballHasher;

impl TarballHasher {
    /// # Errors
    ///
    /// Returns an error if downloading, unpacking, or NAR-hashing the
    /// tarball at `url` fails.
    pub fn hash_tarball_url(url: &str, root: TarballRoot) -> Result<NarHash> {
        let tarball_bytes = Self::download(url)?;
        let dir = tempfile::tempdir().context("Failed to create temp directory")?;
        Self::unpack_tarball(&tarball_bytes, dir.path())?;
        let hashed_path = Self::hashed_path(dir.path(), root)?;
        hash_path(&hashed_path).map_err(|e| anyhow::anyhow!("{e}"))
    }

    fn download(url: &str) -> Result<Vec<u8>> {
        let response = ureq::get(url)
            .call()
            .with_context(|| format!("Failed to download {}", url))?;
        let mut bytes = Vec::new();
        response
            .into_body()
            .into_reader()
            .read_to_end(&mut bytes)
            .context("Failed to read response body")?;
        Ok(bytes)
    }

    fn unpack_tarball(bytes: &[u8], dest: &Path) -> Result<()> {
        let gz = GzDecoder::new(bytes);
        let mut archive = tar::Archive::new(gz);
        archive
            .unpack(dest)
            .with_context(|| format!("Failed to unpack tarball to {}", dest.display()))?;
        Ok(())
    }

    /// The path hashed for the archive unpacked in `parent`:
    /// - `Kept`: `parent`.
    /// - `Stripped`, as `fetchzip` does (`pkgs/build-support/fetchzip/
    ///   default.nix`): a regular file is put in a directory (`[ -f ]`,
    ///   `mkdir $out`), a directory becomes the output itself
    ///   (`mv "$unpackDir/$fn" "$out"`). A lone symlink is an error: `[ -f ]`
    ///   follows it to wherever it points in the build sandbox, which this
    ///   machine cannot tell. A lone entry of any other type, and any other
    ///   number of entries, is fetchzip's error "zip file must contain a
    ///   single file or directory".
    /// - `StrippedIfOneDirectory`, as Nix does: a directory (not a symlink to
    ///   one) is the output, anything else is kept in `parent`.
    fn hashed_path(parent: &Path, root: TarballRoot) -> Result<PathBuf> {
        let entries = fs::read_dir(parent)
            .with_context(|| format!("Failed to read {}", parent.display()))?
            .map(|entry| entry.and_then(|entry| Ok((entry.path(), entry.file_type()?))))
            .collect::<std::io::Result<Vec<_>>>()
            .context("Failed to read directory entry")?;
        Ok(match (root, entries.as_slice()) {
            (TarballRoot::Stripped, [(_, kind)]) if kind.is_file() => parent.to_path_buf(),
            (TarballRoot::Stripped, [(only, kind)]) if kind.is_dir() => only.clone(),
            (TarballRoot::Stripped, [(_, kind)]) if kind.is_symlink() => anyhow::bail!(
                "the archive holds only a symlink, which stripRoot unpacks by where it \
                 points in the build sandbox"
            ),
            (TarballRoot::Stripped, [_]) => {
                anyhow::bail!(
                    "the archive holds only an entry that is no file, directory or symlink"
                )
            }
            (TarballRoot::Stripped, _) => anyhow::bail!(
                "the archive has {} top-level entries, but stripRoot needs exactly one",
                entries.len()
            ),
            (TarballRoot::StrippedIfOneDirectory, [(only, kind)]) if kind.is_dir() => only.clone(),
            (TarballRoot::Kept | TarballRoot::StrippedIfOneDirectory, _) => parent.to_path_buf(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hashed_path(parent: &Path, root: TarballRoot) -> Result<PathBuf> {
        TarballHasher::hashed_path(parent, root)
    }

    #[test]
    fn a_lone_symlink_is_kept_by_nix_and_refused_for_strip_root() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(".", dir.path().join("link")).unwrap();
        assert_eq!(
            hashed_path(dir.path(), TarballRoot::StrippedIfOneDirectory).unwrap(),
            dir.path()
        );
        assert!(hashed_path(dir.path(), TarballRoot::Stripped).is_err());
    }

    #[test]
    fn a_single_top_level_directory_is_stripped_by_both() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("repo-1.0")).unwrap();
        for root in [TarballRoot::Stripped, TarballRoot::StrippedIfOneDirectory] {
            assert_eq!(
                hashed_path(dir.path(), root).unwrap(),
                dir.path().join("repo-1.0")
            );
        }
        assert_eq!(
            hashed_path(dir.path(), TarballRoot::Kept).unwrap(),
            dir.path()
        );
    }

    #[test]
    fn a_single_top_level_file_is_kept_in_its_directory() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("file"), "x").unwrap();
        for root in [TarballRoot::Stripped, TarballRoot::StrippedIfOneDirectory] {
            assert_eq!(hashed_path(dir.path(), root).unwrap(), dir.path());
        }
    }

    #[test]
    fn several_entries_fail_fetchzip_and_are_kept_by_fetch_tarball() {
        let dir = tempfile::tempdir().unwrap();
        assert!(hashed_path(dir.path(), TarballRoot::Stripped).is_err());
        fs::create_dir(dir.path().join("a")).unwrap();
        fs::write(dir.path().join("b"), "x").unwrap();
        assert!(hashed_path(dir.path(), TarballRoot::Stripped).is_err());
        assert_eq!(
            hashed_path(dir.path(), TarballRoot::StrippedIfOneDirectory).unwrap(),
            dir.path()
        );
    }
}
