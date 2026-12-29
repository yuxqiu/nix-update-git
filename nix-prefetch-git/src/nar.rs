//! NAR serialization and SHA-256 hashing.
//!
//! Produces the same hash as `nix hash path`, so it can be used as a
//! drop-in replacement for the NAR-hashing step in `nix-prefetch-git`.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

/// A SHA-256 NAR hash in multiple output formats.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NarHash {
    /// SRI-format hash, e.g. `"sha256-RTt0byvWGFjqkJXE1t1DjWlJqmE0rq94KOGojukeD6M="`.
    pub sri: String,
    /// Nix-base32 hash, e.g. `"0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n"`.
    pub nix32: String,
}

/// Compute the NAR SHA-256 hash of a filesystem path.
///
/// This serialises the path into the NAR format and hashes the resulting
/// byte stream with SHA-256. The result is returned in both SRI and
/// nix-base32 formats.
///
/// # Errors
///
/// Returns an error if `path` cannot be read, or holds a file that is no
/// regular file, directory or symlink (Nix refuses those too).
pub fn hash_path(path: &Path) -> crate::Result<NarHash> {
    let mut hasher = Sha256::new();
    write_str(&mut hasher, b"nix-archive-1")
        .and_then(|()| write_node(&mut hasher, path))
        .map_err(|source| crate::Error::NarHash {
            path: path.display().to_string(),
            source,
        })?;
    Ok(digest_to_nar_hash(&hasher.finalize()))
}

/// Writes the NAR of `path` as Nix's `SourceAccessor::dumpPath`
/// (`src/libutil/archive.cc`) does: symlinks not followed, directory
/// entries sorted by name bytes, a regular file executable when its owner
/// may execute it (`S_IXUSR`, `src/libutil/posix-source-accessor.cc`).
fn write_node(out: &mut impl Write, path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    let kind = metadata.file_type();
    write_str(out, b"(")?;
    if kind.is_file() {
        write_str(out, b"type")?;
        write_str(out, b"regular")?;
        if metadata.permissions().mode() & 0o100 != 0 {
            write_str(out, b"executable")?;
            write_str(out, b"")?;
        }
        write_str(out, b"contents")?;
        let len = metadata.len();
        out.write_all(&len.to_le_bytes())?;
        let copied = io::copy(&mut fs::File::open(path)?.take(len), out)?;
        if copied != len {
            return Err(io::Error::other(format!(
                "{} changed size while it was read",
                path.display()
            )));
        }
        write_padding(out, len)?;
    } else if kind.is_symlink() {
        write_str(out, b"type")?;
        write_str(out, b"symlink")?;
        write_str(out, b"target")?;
        write_str(out, fs::read_link(path)?.as_os_str().as_bytes())?;
    } else if kind.is_dir() {
        write_str(out, b"type")?;
        write_str(out, b"directory")?;
        let mut names = fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        for name in names {
            write_str(out, b"entry")?;
            write_str(out, b"(")?;
            write_str(out, b"name")?;
            write_str(out, name.as_bytes())?;
            write_str(out, b"node")?;
            write_node(out, &path.join(&name))?;
            write_str(out, b")")?;
        }
    } else {
        return Err(io::Error::other(format!(
            "{} has an unsupported type",
            path.display()
        )));
    }
    write_str(out, b")")
}

/// A NAR string: its length as a little-endian u64, its bytes, and zero
/// padding to a multiple of 8 bytes (Nix `src/libutil/serialise.cc`).
fn write_str(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    out.write_all(&(bytes.len() as u64).to_le_bytes())?;
    out.write_all(bytes)?;
    write_padding(out, bytes.len() as u64)
}

fn write_padding(out: &mut impl Write, len: u64) -> io::Result<()> {
    let padding = (8 - len % 8) % 8;
    out.write_all(&[0; 8][..usize::try_from(padding).expect("below 8")])
}

/// Compute a flat SHA-256 hash of raw bytes.
///
/// This produces the same hash as `outputHashMode = "flat"` in Nix,
/// which simply hashes the file content directly (not NAR-serialized).
/// Used by `fetchurl` and `fetchpatch` which use flat hashing.
#[must_use]
pub fn flat_hash(content: &[u8]) -> NarHash {
    digest_to_nar_hash(&Sha256::digest(content))
}

fn digest_to_nar_hash(digest: &[u8]) -> NarHash {
    NarHash {
        sri: format!("sha256-{}", STANDARD.encode(digest)),
        nix32: nix_base32::to_nix_base32(digest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_hash_simple_directory() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("hello.txt"), "hello world\n").unwrap();

        let result = hash_path(dir.path()).unwrap();

        assert_eq!(
            result.sri,
            "sha256-RTt0byvWGFjqkJXE1t1DjWlJqmE0rq94KOGojukeD6M="
        );
        // `nix hash convert --hash-algo sha256 --to nix32` of the SRI above.
        assert_eq!(
            result.nix32,
            "18qg3vlqxa7151wazbilc6m4jscd8gfxdi4mj3m5h66n5dpp8fs5"
        );
    }

    fn file(path: &Path, content: &str, mode: u32) {
        fs::write(path, content).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Each expected hash is `nix hash path` (Nix 2.35.6) of the same tree.
    #[test]
    fn hashes_as_nix_hash_path() {
        let tree = tempfile::tempdir().unwrap();
        let root = tree.path();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir(root.join("empty")).unwrap();
        file(&root.join("a"), "x\n", 0o654);
        file(&root.join("run"), "#!/bin/sh\n", 0o755);
        file(&root.join("Z"), "", 0o644);
        file(&root.join("sub/n"), "nested content!!", 0o644);
        std::os::unix::fs::symlink("../a", root.join("sub/link")).unwrap();
        assert_eq!(
            hash_path(root).unwrap().sri,
            "sha256-9srKScFG/QzsquD4H4q0fXezY/shH0t6ViqLoDOcbgQ="
        );
        let single = root.join("single");
        file(&single, "x\n", 0o644);
        assert_eq!(
            hash_path(&single).unwrap().sri,
            "sha256-7LbDw7WtaXyYkUf3lK4/XPnSf24DWHcygBgPAIKKa0I="
        );
    }

    #[test]
    fn only_the_owner_execute_bit_makes_a_file_executable() {
        for (mode, sri) in [
            (0o700, "sha256-j34GiMa23VX1xzquy1CSE30Nr/9naQUXxxMsmra8oEw="),
            (0o654, "sha256-LXV/Bt1ZDZpoJR18KsaA8OgdcDnm8RNdby+8DHwf7Ts="),
        ] {
            let dir = tempfile::tempdir().unwrap();
            file(&dir.path().join("f"), "x\n", mode);
            assert_eq!(hash_path(dir.path()).unwrap().sri, sri, "{mode:o}");
        }
    }
}
