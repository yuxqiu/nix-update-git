use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use tempfile::TempDir;

use crate::utils::download::download;

/// What of an unpacked archive is its root, the source it holds.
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

/// An unpacked archive, in a temporary directory removed with this value.
pub struct UnpackedTarball {
    _parent: TempDir,
    path: PathBuf,
}

impl UnpackedTarball {
    /// The archive at `url`, unpacked.
    ///
    /// # Errors
    ///
    /// Returns an error if downloading or unpacking the archive fails, or it
    /// has no root `root`.
    pub fn download(url: &str, root: TarballRoot) -> Result<Self> {
        let parent = tempfile::tempdir().context("Failed to create temp directory")?;
        unpack_tarball(&download(url)?, parent.path())?;
        let path = root_path(parent.path(), root)?;
        Ok(Self {
            _parent: parent,
            path,
        })
    }

    /// The directory that is its root.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn unpack_tarball(bytes: &[u8], dest: &Path) -> Result<()> {
    let gz = GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(gz);
    archive
        .unpack(dest)
        .with_context(|| format!("Failed to unpack tarball to {}", dest.display()))?;
    Ok(())
}

/// The root of the archive unpacked in `parent`:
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
fn root_path(parent: &Path, root: TarballRoot) -> Result<PathBuf> {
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
            anyhow::bail!("the archive holds only an entry that is no file, directory or symlink")
        }
        (TarballRoot::Stripped, _) => anyhow::bail!(
            "the archive has {} top-level entries, but stripRoot needs exactly one",
            entries.len()
        ),
        (TarballRoot::StrippedIfOneDirectory, [(only, kind)]) if kind.is_dir() => only.clone(),
        (TarballRoot::Kept | TarballRoot::StrippedIfOneDirectory, _) => parent.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lone_symlink_is_kept_by_nix_and_refused_for_strip_root() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(".", dir.path().join("link")).unwrap();
        assert_eq!(
            root_path(dir.path(), TarballRoot::StrippedIfOneDirectory).unwrap(),
            dir.path()
        );
        assert!(root_path(dir.path(), TarballRoot::Stripped).is_err());
    }

    #[test]
    fn a_single_top_level_directory_is_stripped_by_both() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("repo-1.0")).unwrap();
        for root in [TarballRoot::Stripped, TarballRoot::StrippedIfOneDirectory] {
            assert_eq!(
                root_path(dir.path(), root).unwrap(),
                dir.path().join("repo-1.0")
            );
        }
        assert_eq!(
            root_path(dir.path(), TarballRoot::Kept).unwrap(),
            dir.path()
        );
    }

    #[test]
    fn a_single_top_level_file_is_kept_in_its_directory() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("file"), "x").unwrap();
        for root in [TarballRoot::Stripped, TarballRoot::StrippedIfOneDirectory] {
            assert_eq!(root_path(dir.path(), root).unwrap(), dir.path());
        }
    }

    #[test]
    fn several_entries_fail_fetchzip_and_are_kept_by_fetch_tarball() {
        let dir = tempfile::tempdir().unwrap();
        assert!(root_path(dir.path(), TarballRoot::Stripped).is_err());
        fs::create_dir(dir.path().join("a")).unwrap();
        fs::write(dir.path().join("b"), "x").unwrap();
        assert!(root_path(dir.path(), TarballRoot::Stripped).is_err());
        assert_eq!(
            root_path(dir.path(), TarballRoot::StrippedIfOneDirectory).unwrap(),
            dir.path()
        );
    }
}
