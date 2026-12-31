pub mod dependencies;
mod download;
pub mod patch;
pub mod tarball;
pub mod version;

pub use nix_prefetch_git::NarHash;
pub use nix_prefetch_git::nar::flat_hash;
pub use nix_prefetch_git::nar::hash_path;
pub use patch::{PatchHasher, PatchOptions};
pub use tarball::{TarballRoot, UnpackedTarball};
pub use version::{VersionDetector, is_commit_hash};
