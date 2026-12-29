//! The steps every source rule shares between deciding and editing: asking
//! for a repository's refs, and turning a decision into edits once the new
//! hash is known.
//!
//! A rule extracts a typed description of its source from the syntax,
//! decides in plain code from that description and the refs, and returns a
//! [`Plan`]; [`Plan::finish`] asks the remote for the one hash the plan
//! needs and writes it into every hash attribute of the call.

use std::sync::Arc;

use nix_prefetch_git::NarHash;

use crate::parser::{AttrError, ParsedAttrs, TextRange};
use crate::remote::{HashRequest, Refs, Remote};
use crate::rules::fetcher::kind::FetcherKind;
use crate::rules::traits::{Problem, Update};

/// The tags and branches of the repository at `git_url`.
pub fn refs(remote: &dyn Remote, git_url: &str) -> Result<Arc<Refs>, Problem> {
    remote
        .refs(git_url)
        .map_err(|source| Problem::RefsUnavailable {
            git_url: git_url.to_string(),
            source,
        })
}

/// One hash attribute of a fetcher call.
struct HashField {
    key: &'static str,
    range: TextRange,
    empty: bool,
}

/// The hash attributes a fetcher call writes, each from the same NAR hash:
/// those of `FetcherKind::hash_keys` the call sets.
pub struct HashFields {
    fetcher: &'static str,
    /// The hash attributes written as string literals.
    fields: Vec<HashField>,
    /// A hash attribute set that no edit can update.
    unwritable: Option<Unwritable>,
}

/// A hash attribute set that no edit can update.
#[derive(Clone, Copy)]
enum Unwritable {
    /// Set without a string literal (`hash = srcHash;`, `inherit hash;`).
    NotLiteral(&'static str),
    /// One of `FetcherKind::uncomputed_hash_keys` set to other than `""`, or
    /// `outputHashAlgo` naming an algorithm other than SHA-256.
    NotComputed(&'static str),
}

impl HashFields {
    #[must_use]
    pub fn of(kind: FetcherKind, parsed: &ParsedAttrs) -> Self {
        let set = || {
            kind.hash_keys()
                .iter()
                .copied()
                .filter(|&key| parsed.get(key).is_some())
        };
        let fields = set()
            .filter_map(|key| {
                let (value, range) = parsed.written(key)?;
                Some(HashField {
                    key,
                    range,
                    empty: value.is_empty(),
                })
            })
            .collect();
        let not_literal = || {
            set()
                .find(|&key| parsed.written(key).is_none())
                .map(Unwritable::NotLiteral)
        };
        let other_algorithm = || {
            kind.uncomputed_hash_keys()
                .iter()
                .copied()
                .find(|&key| parsed.get(key).is_some() && parsed.string(key) != Ok(Some("")))
                .map(Unwritable::NotComputed)
        };
        // `outputHashAlgo` matters only next to `outputHash`: nixpkgs
        // `lib/fetchers.nix` `normalizeHash` replaces it when `hash` or
        // `sha256` is given, and `fetchurl/default.nix` reads it only when
        // `outputHash` is the hash used. There `fetchgit/default.nix` writes
        // `"${outputHashAlgo}:${outputHash}"` unless `outputHashAlgo` is null
        // or prefixes the hash, and `fetchurl` hashes with `outputHashAlgo`:
        // the SHA-256 written here is right only for null, `""` and
        // `"sha256"`.
        let output_hash_algo = || {
            const KEY: &str = "outputHashAlgo";
            let hashed =
                kind.hash_keys().contains(&"outputHash") && parsed.get("outputHash").is_some();
            match parsed.string(KEY) {
                _ if !hashed => None,
                Ok(None | Some("" | "sha256")) | Err(AttrError::Null(_)) => None,
                Err(AttrError::NotLiteral(_)) => Some(Unwritable::NotLiteral(KEY)),
                Ok(Some(_)) | Err(_) => Some(Unwritable::NotComputed(KEY)),
            }
        };
        Self {
            fetcher: kind.name(),
            fields,
            unwritable: not_literal()
                .or_else(other_algorithm)
                .or_else(output_hash_algo),
        }
    }

    /// The call has no hash attribute: nothing goes stale when its ref
    /// moves.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.unwritable.is_none()
    }

    /// Whether a hash attribute is `""`, waiting to be filled.
    fn has_empty(&self) -> bool {
        self.fields.iter().any(|field| field.empty)
    }

    /// `sha256` takes the nix32 form, `hash` and `outputHash` the SRI form.
    fn edits(&self, hash: &NarHash) -> Vec<Update> {
        self.fields
            .iter()
            .map(|field| {
                let value = if field.key == "sha256" {
                    &hash.nix32
                } else {
                    &hash.sri
                };
                Update::string_literal(self.fetcher, field.key, value, field.range)
            })
            .collect()
    }
}

/// The hash a plan's edits must carry: what to ask for, and where it goes.
struct Rehash {
    request: HashRequest,
    fields: HashFields,
}

/// Where a source is once its plan's edits are written.
#[derive(Clone, Copy)]
pub enum SourceAt<'a> {
    /// It moved to this ref or URL.
    Moved(&'a str),
    /// It stays at this ref or URL; `None` when it names none.
    Current(Option<&'a str>),
}

/// What a rule decided for one source: its edits, and the hash they need.
pub struct Plan {
    edits: Vec<Update>,
    rehash: Option<Rehash>,
}

impl Plan {
    /// A plan that writes `edits` and no hash.
    const fn edits_only(edits: Vec<Update>) -> Self {
        Self {
            edits,
            rehash: None,
        }
    }

    /// The plan for a source at `source_url` with `edits`. When the source
    /// moved or one of its hash attributes `fields` is empty, the plan also
    /// asks for the hash of the source where `at` says it is, as `request`
    /// builds it, or the problem `request` returns when it cannot build one.
    /// With nothing to hash at, that is `Problem::NothingToHash`; with a
    /// hash attribute no edit can update, `Problem::HashNotLiteral` or
    /// `Problem::HashNotComputed`.
    pub fn new(
        edits: Vec<Update>,
        fields: HashFields,
        source_url: &str,
        at: SourceAt<'_>,
        request: impl FnOnce(&str) -> Result<HashRequest, Problem>,
    ) -> Result<Self, Problem> {
        let at = match at {
            _ if fields.is_empty() => return Ok(Self::edits_only(edits)),
            SourceAt::Moved(at) => at,
            SourceAt::Current(at) if fields.has_empty() => {
                at.ok_or_else(|| Problem::NothingToHash {
                    url: source_url.to_string(),
                })?
            }
            SourceAt::Current(_) => return Ok(Self::edits_only(edits)),
        };
        let url = source_url.to_string();
        match fields.unwritable {
            Some(Unwritable::NotLiteral(key)) => return Err(Problem::HashNotLiteral { url, key }),
            Some(Unwritable::NotComputed(key)) => {
                return Err(Problem::HashNotComputed { url, key });
            }
            None => {}
        }
        let request = request(at)?;
        Ok(Self {
            edits,
            rehash: Some(Rehash { request, fields }),
        })
    }

    /// Every edit of the plan, the new hash included. When the hash cannot
    /// be computed, no edit is kept: a ref never moves without its hash.
    pub fn finish(self, remote: &dyn Remote) -> Result<Vec<Update>, Problem> {
        let Self { mut edits, rehash } = self;
        if let Some(Rehash { request, fields }) = rehash {
            let hash = remote
                .hash(&request)
                .map_err(|source| Problem::HashPrefetchFailed {
                    request: Box::new(request),
                    source,
                })?;
            edits.extend(fields.edits(&hash));
        }
        Ok(edits)
    }
}

/// Test helpers shared by the rules' tests.
#[cfg(test)]
pub mod test_support {
    use std::sync::{Arc, Mutex};

    use nix_prefetch_git::NarHash;

    use crate::parser::{NixFile, NixNode};
    use crate::remote::{GitRef, HashRequest, RefKind, Refs, Remote};
    use crate::rules::traits::Update;

    /// A remote whose every repository has the same refs, and that answers
    /// every hash request with [`NEW_SRI`] / [`NEW_NIX32`], recording the
    /// requests.
    pub struct FixedRemote {
        refs: Arc<Refs>,
        asked: Mutex<Vec<HashRequest>>,
    }

    pub const NEW_SRI: &str = "sha256-new";
    pub const NEW_NIX32: &str = "new";

    impl FixedRemote {
        pub fn new(refs: Refs) -> Self {
            Self {
                refs: Arc::new(refs),
                asked: Mutex::default(),
            }
        }

        /// The hash requests asked so far.
        pub fn asked(&self) -> Vec<HashRequest> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl Remote for FixedRemote {
        fn refs(&self, _url: &str) -> anyhow::Result<Arc<Refs>> {
            Ok(Arc::clone(&self.refs))
        }

        fn hash(&self, request: &HashRequest) -> anyhow::Result<NarHash> {
            self.asked.lock().unwrap().push(request.clone());
            Ok(NarHash {
                sri: NEW_SRI.to_string(),
                nix32: NEW_NIX32.to_string(),
            })
        }
    }

    /// `(label, replacement)` of every edit.
    pub fn labels(edits: &[Update]) -> Vec<(String, String)> {
        edits
            .iter()
            .map(|edit| (edit.field().to_string(), edit.replacement().to_string()))
            .collect()
    }

    /// The first call of a function named `name` in `source`.
    pub fn apply_node(source: &str, name: &str) -> NixNode {
        NixFile::parse(source)
            .unwrap()
            .root_node()
            .traverse()
            .find(|node| {
                node.kind() == rnix::SyntaxKind::NODE_APPLY
                    && node.apply_function_name().as_deref() == Some(name)
            })
            .unwrap()
    }

    /// Refs with branch `main` at `aaaa…` and the given `(tag, sha)` pairs.
    pub fn refs(tags: &[(&str, &str)]) -> Refs {
        let mut refs = vec![GitRef {
            kind: RefKind::Branch,
            name: "main".to_string(),
            sha: "a".repeat(40),
        }];
        refs.extend(tags.iter().map(|(name, sha)| GitRef {
            kind: RefKind::Tag,
            name: (*name).to_string(),
            sha: (*sha).to_string(),
        }));
        Refs::new(refs)
    }

    pub fn edit(label: &str, value: &str) -> (String, String) {
        (label.to_string(), format!("\"{value}\""))
    }
}
