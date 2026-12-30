//! The steps every source rule shares between deciding and editing: asking
//! for a repository's refs, and turning a decision into edits once the new
//! hash is known.
//!
//! A rule extracts a typed description of its source from the syntax,
//! decides in plain code from that description and the refs, and returns a
//! [`Plan`]; [`Plan::finish`] asks the remote for the hashes the plan
//! needs (the source's, and its dependencies') and writes each into its
//! attributes.

use std::sync::Arc;

use nix_prefetch_git::NarHash;

use crate::parser::{AttrError, ParsedAttrs, TextRange};
use crate::remote::{HashRequest, Refs, Remote};
use crate::rules::fetcher::Unreproducible;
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

/// One hash attribute of a call.
struct HashField {
    key: &'static str,
    range: TextRange,
    empty: bool,
}

/// The hash attributes a call sets for one source, each written from the same
/// NAR hash.
pub struct HashFields {
    function: &'static str,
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
    /// One of the `uncomputed` keys of [`HashFields::read`] set to other than
    /// `""`, or `outputHashAlgo` naming an algorithm other than SHA-256.
    NotComputed(&'static str),
}

impl HashFields {
    /// The hash attributes of a call of the fetcher `kind`.
    #[must_use]
    pub fn of(kind: FetcherKind, parsed: &ParsedAttrs) -> Self {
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
        let mut fields = Self::read(
            kind.name(),
            kind.hash_keys(),
            kind.uncomputed_hash_keys(),
            parsed,
        );
        fields.unwritable = fields.unwritable.or_else(output_hash_algo);
        fields
    }

    /// The hash attributes `keys` a call of `function` sets in `parsed`;
    /// `uncomputed` are those asking for a hash this tool does not compute.
    #[must_use]
    pub fn read(
        function: &'static str,
        keys: &[&'static str],
        uncomputed: &[&'static str],
        parsed: &ParsedAttrs,
    ) -> Self {
        let set = || {
            keys.iter()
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
            uncomputed
                .iter()
                .copied()
                .find(|&key| parsed.get(key).is_some() && parsed.string(key) != Ok(Some("")))
                .map(Unwritable::NotComputed)
        };
        Self {
            function,
            fields,
            unwritable: not_literal().or_else(other_algorithm),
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
                Update::string_literal(self.function, field.key, value, field.range)
            })
            .collect()
    }
}

/// The hash a plan's edits must carry: what to ask for, and where it goes.
struct Rehash {
    request: HashRequest,
    fields: HashFields,
}

impl Rehash {
    /// The new hash the attributes `fields` of a call need. When the source
    /// at `url` moved or one of `fields` is empty, that is its hash where
    /// `at` says it is, as `request` builds it, or
    /// `Problem::HashNotReproducible` when it cannot. With nothing to hash
    /// at, that is `Problem::NothingToHash`; with a hash attribute no edit
    /// can update, `Problem::HashNotLiteral` or `Problem::HashNotComputed`.
    fn needed(
        fields: HashFields,
        url: &str,
        at: SourceAt<'_>,
        request: impl FnOnce(&str) -> Result<HashRequest, Unreproducible>,
    ) -> Result<Option<Self>, Problem> {
        let at = match at {
            _ if fields.is_empty() => return Ok(None),
            SourceAt::Moved(at) => at,
            SourceAt::Current(at) if fields.has_empty() => {
                at.ok_or_else(|| Problem::NothingToHash {
                    url: url.to_string(),
                })?
            }
            SourceAt::Current(_) => return Ok(None),
        };
        let url = url.to_string();
        match fields.unwritable {
            Some(Unwritable::NotLiteral(key)) => return Err(Problem::HashNotLiteral { url, key }),
            Some(Unwritable::NotComputed(key)) => {
                return Err(Problem::HashNotComputed { url, key });
            }
            None => {}
        }
        let request = request(at).map_err(|reason| Problem::HashNotReproducible { url, reason })?;
        Ok(Some(Self { request, fields }))
    }

    /// The edits writing the hash `remote` gives.
    fn edits(self, remote: &dyn Remote) -> Result<Vec<Update>, Problem> {
        let Self { request, fields } = self;
        Ok(fields.edits(&hash(remote, request)?))
    }
}

/// The hash `request` asks for.
pub fn hash(remote: &dyn Remote, request: HashRequest) -> Result<NarHash, Problem> {
    remote
        .hash(&request)
        .map_err(|source| Problem::HashPrefetchFailed {
            request: Box::new(request),
            source,
        })
}

/// Where a source is once its plan's edits are written.
#[derive(Clone, Copy)]
pub enum SourceAt<'a> {
    /// It moved to this ref or URL.
    Moved(&'a str),
    /// It stays at this ref or URL; `None` when it names none.
    Current(Option<&'a str>),
}

/// What a rule decided for one source: its edits, and the hashes they need.
pub struct Plan {
    edits: Vec<Update>,
    source: Option<Rehash>,
    dependencies: Option<Rehash>,
}

impl Plan {
    /// The plan for a source at `source_url` with `edits`, and the new hash
    /// `fields` need ([`Rehash::needed`]).
    pub fn new(
        edits: Vec<Update>,
        fields: HashFields,
        source_url: &str,
        at: SourceAt<'_>,
        request: impl FnOnce(&str) -> Result<HashRequest, Unreproducible>,
    ) -> Result<Self, Problem> {
        Ok(Self {
            edits,
            source: Rehash::needed(fields, source_url, at, request)?,
            dependencies: None,
        })
    }

    /// This plan with the new hash of the source's dependencies `fields`
    /// need ([`Rehash::needed`]); `url` says whose they are.
    pub fn with_dependencies(
        self,
        fields: HashFields,
        url: &str,
        at: SourceAt<'_>,
        request: impl FnOnce(&str) -> Result<HashRequest, Unreproducible>,
    ) -> Result<Self, Problem> {
        Ok(Self {
            dependencies: Rehash::needed(fields, url, at, request)?,
            ..self
        })
    }

    /// Every edit of the plan, the new hashes included. When a hash cannot
    /// be computed, no edit is kept: a ref never moves without its hash.
    pub fn finish(self, remote: &dyn Remote) -> Result<Vec<Update>, Problem> {
        let edits_of = |rehash: Option<Rehash>| rehash.map_or(Ok(vec![]), |r| r.edits(remote));
        // The dependencies first: `LiveRemote` fetches their source for them,
        // and then has its hash, too.
        let dependencies = edits_of(self.dependencies)?;
        let source = edits_of(self.source)?;
        Ok([self.edits, source, dependencies].concat())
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
