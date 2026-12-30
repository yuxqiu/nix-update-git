//! Why the hash of a fetcher's source cannot be computed here.

use std::fmt;

use crate::parser::{AttrError, ParsedAttrs};

/// Why the hash of a source cannot be reproduced here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unreproducible {
    /// An attribute, set to other than its default, that changes what is
    /// downloaded or how it is hashed in a way this tool does not
    /// reproduce.
    Sets(&'static str),
    /// A `decode` command other than `cat`.
    Decode(String),
    /// An attribute the hash depends on that cannot be read.
    Unreadable(AttrError),
    /// A combination of attributes nixpkgs refuses to evaluate, named here.
    NixpkgsRejects(&'static str),
    /// Dependencies asked for of a source that is a patch.
    PatchSource,
}

impl From<AttrError> for Unreproducible {
    fn from(error: AttrError) -> Self {
        Self::Unreadable(error)
    }
}

impl fmt::Display for Unreproducible {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sets(key) => write!(f, "it sets {key}"),
            Self::Decode(command) => write!(f, "it decodes with '{command}', not 'cat'"),
            Self::Unreadable(error) => write!(f, "{error}"),
            Self::NixpkgsRejects(what) => write!(f, "it sets {what}, which nixpkgs rejects"),
            Self::PatchSource => write!(f, "its src is a patch, which holds no lockfile"),
        }
    }
}

/// Checks that `key`, as `read` reads it from `parsed`, leaves `default`
/// in place: unset or written as `default`.
///
/// # Errors
///
/// `Unreproducible::Sets` for another value, `Unreproducible::Unreadable`
/// for one that cannot be read.
pub fn require_default<'a, T: PartialEq>(
    parsed: &'a ParsedAttrs,
    key: &'static str,
    read: impl FnOnce(&'a ParsedAttrs, &str) -> Result<Option<T>, AttrError>,
    default: &T,
) -> Result<(), Unreproducible> {
    match read(parsed, key)? {
        Some(value) if value != *default => Err(Unreproducible::Sets(key)),
        _ => Ok(()),
    }
}
