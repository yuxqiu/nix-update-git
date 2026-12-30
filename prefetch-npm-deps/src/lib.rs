//! nixpkgs' `prefetch-npm-deps` (`pkgs/build-support/node/prefetch-npm-deps`,
//! commit 28546d7e39c883b9d969f41bc57020a470838a56) as a library.
//!
//! It writes the npm cache that `fetchNpmDeps` hashes as `npmDepsHash`.
//! `parse` and `cacache` follow upstream file by file, so a change there can
//! be carried over. Different here: the caller gives the [`Fetch`] function
//! instead of upstream's environment variables, a tarball is checked against
//! its lockfile integrity (upstream leaves that to the hash Nix expects), a
//! packument that cannot be fetched is an error unless the registry says it
//! has none, and a git dependency is packed as in a Nix build whatever the
//! caller's umask, environment or files are. Upstream's `--fixup-lockfile` and `--map-cache`, which run while
//! building, are left out.

use crate::cacache::{Cache, ReqHeaders};
use anyhow::anyhow;
use rayon::prelude::*;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
};
use url::Url;

mod cacache;
mod parse;

/// Downloads a URL; `None` when the server says it has no such file.
pub type Fetch<'a> = dyn Fn(&Url) -> anyhow::Result<Option<Vec<u8>>> + Sync + 'a;

/// The arguments of `fetchNpmDeps` that change what it fetches.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Options {
    /// `fetcherVersion`: 2 also caches the packuments.
    pub fetcher_version: usize,
    pub force_git_deps: bool,
    pub force_empty_cache: bool,
}

/// Writes to the directory `out` what `fetchNpmDeps` outputs for the lockfile
/// `lock_content`. Runs on the current rayon thread pool.
///
/// # Errors
///
/// Returns an error if the lockfile cannot be read, or a dependency cannot be
/// fetched or does not match its integrity.
pub fn prefetch(
    lock_content: &str,
    options: &Options,
    fetch: &Fetch,
    out: &Path,
) -> anyhow::Result<()> {
    let packages = parse::lockfile(
        lock_content,
        options.force_git_deps,
        options.force_empty_cache,
        fetch,
    )?;

    let cache = Cache::new(out.join("_cacache"));
    cache.init()?;

    // Collect package names and their versions from the lockfile for packument filtering.
    // For non-aliased packages: extract from lockfile keys like "node_modules/@scope/name" -> "@scope/name"
    // For aliased packages: the name is already the real package name (e.g., "string-width" not "string-width-cjs")
    // We only care about packages that have a version string (registry packages).
    let mut package_versions: HashMap<String, HashSet<String>> = HashMap::new();
    for p in &packages {
        if let Some(version) = &p.version {
            let pkg_name = p
                .name
                .rsplit_once("node_modules/")
                .map(|(_, name)| name.to_string())
                .unwrap_or_else(|| p.name.clone());
            package_versions
                .entry(pkg_name)
                .or_default()
                .insert(version.to_string());
        }
    }

    // Fetch and cache tarballs
    packages.into_par_iter().try_for_each(|package| {
        let tarball = package
            .tarball(fetch)
            .map_err(|e| anyhow!("couldn't fetch {} at {}: {e:?}", package.name, package.url))?;
        let integrity = package.integrity().map(ToString::to_string);

        cache
            .put(
                format!("make-fetch-happen:request-cache:{}", package.url),
                package.url,
                &tarball,
                integrity,
                None, // tarballs don't need special request headers
            )
            .map_err(|e| anyhow!("couldn't insert cache entry for {}: {e:?}", package.name))?;

        Ok::<_, anyhow::Error>(())
    })?;

    // Fetch and cache packuments (package metadata) - only for fetcher version 2+
    if options.fetcher_version >= 2 {
        fetch_packuments(&cache, fetch, package_versions)?;
        fs::write(
            out.join(".fetcher-version"),
            options.fetcher_version.to_string(),
        )?;
    }

    fs::write(out.join("package-lock.json"), lock_content)?;

    Ok(())
}

/// Get the packument URL for a package name
fn get_packument_url(registry: &str, package_name: &str) -> anyhow::Result<Url> {
    // URL-encode the package name for scoped packages
    let encoded_name = package_name.replace('/', "%2f");
    Url::parse(&format!("{registry}/{encoded_name}"))
        .map_err(|e| anyhow!("failed to construct packument URL: {e}"))
}

/// Normalize packument data to ensure determinism.
///
/// Filters to whitelisted fields and requested versions only.
/// Allowed top-level fields in normalized packuments.
///
/// For lockfile-based installs, versions are exact (e.g., "4.17.21") so npm-pick-manifest
/// just does a direct `versions[ver]` lookup. Tarballs are fetched via the resolved URL.
const ALLOWED_TOP_LEVEL_FIELDS: &[&str] = &["name", "versions"];

/// Allowed fields in version objects.
///
/// Based on analysis of pacote, npm-pick-manifest, npm-install-checks, and arborist.
/// Only fields actually read during `npm install` are included.
const ALLOWED_VERSION_FIELDS: &[&str] = &[
    "name",
    "version",
    // Dependencies
    "dependencies",
    "devDependencies",
    "peerDependencies",
    "peerDependenciesMeta",
    "optionalDependencies",
    "bundleDependencies",
    "bundledDependencies",
    // Distribution (tarball URL and integrity)
    "dist",
    // Executables
    "bin",
    // Platform constraints (npm-install-checks)
    "engines",
    "os",
    "cpu",
    // Lifecycle scripts
    "scripts",
];

/// Allowed fields in `dist` sub-objects.
///
/// Only fields that npm reads during `npm install` are included.
/// Excluded volatile fields:
///   - `signatures`: changes when npm rotates registry signing keys
///   - `npm-signature`: legacy signature format, also mutable
///   - `attestations`: provenance attestations, can be added/updated post-publish
///   - `fileCount`, `unpackedSize`: informational only, not used during install
const ALLOWED_DIST_FIELDS: &[&str] = &[
    "tarball",   // URL to download the package tarball
    "integrity", // SRI hash for verification (e.g., sha512-...)
    "shasum",    // SHA-1 fallback hash for older lockfiles
];

fn normalize_packument(
    package_name: &str,
    data: &[u8],
    requested_versions: &HashSet<String>,
) -> anyhow::Result<Vec<u8>> {
    let mut json: Value = serde_json::from_slice(data)
        .map_err(|e| anyhow!("failed to parse packument JSON for {package_name}: {e}"))?;

    let obj = json
        .as_object_mut()
        .ok_or_else(|| anyhow!("packument for {package_name} is not a JSON object"))?;

    // Keep only whitelisted top-level fields to ensure determinism
    obj.retain(|key, _| ALLOWED_TOP_LEVEL_FIELDS.contains(&key.as_str()));

    // Filter and normalize versions
    if let Some(Value::Object(versions)) = obj.get_mut("versions") {
        // Only keep versions that are in the lockfile
        versions.retain(|version, _| requested_versions.contains(version));

        // Normalize each version object to only include necessary fields
        for version_val in versions.values_mut() {
            if let Some(version_obj) = version_val.as_object_mut() {
                version_obj.retain(|key, _| ALLOWED_VERSION_FIELDS.contains(&key.as_str()));

                // Normalize the dist sub-object to strip volatile fields
                // (signatures, npm-signature, attestations, fileCount, unpackedSize)
                if let Some(Value::Object(dist_obj)) = version_obj.get_mut("dist") {
                    dist_obj.retain(|key, _| ALLOWED_DIST_FIELDS.contains(&key.as_str()));
                }
            }
        }
    }

    serde_json::to_vec(&json)
        .map_err(|e| anyhow!("failed to re-serialize packument for {package_name}: {e}"))
}

/// Fetch and cache packuments (package metadata) for all packages.
///
/// This is needed because npm may query package metadata for optional peer dependencies
/// and for workspace packages.
///
/// npm's cache policy checks that the Accept header matches between the cached
/// request and the new request. npm can request packuments with two different headers:
/// 1. "corgiDoc" (abbreviated metadata) - used initially
/// 2. "fullDoc" (full metadata) - used when npm needs full package info (e.g., workspaces)
///
/// We cache both versions to ensure cache hits regardless of which header npm uses.
/// A package whose packument the registry does not have is left out, as npm
/// may never ask for it.
/// See: pacote/lib/registry.js and @npmcli/arborist/lib/arborist/build-ideal-tree.js
fn fetch_packuments(
    cache: &Cache,
    fetch: &Fetch,
    package_versions: HashMap<String, HashSet<String>>,
) -> anyhow::Result<()> {
    const CORGI_DOC: &str =
        "application/vnd.npm.install-v1+json; q=1.0, application/json; q=0.8, */*";
    const FULL_DOC: &str = "application/json";

    package_versions
        .into_par_iter()
        .try_for_each(|(package_name, requested_versions)| {
            let packument_url = get_packument_url("https://registry.npmjs.org", &package_name)?;

            if let Some(packument_data) = fetch(&packument_url)? {
                    let normalized_data =
                        normalize_packument(&package_name, &packument_data, &requested_versions)?;

                    // npm's make-fetch-happen uses the URL-encoded form for cache keys
                    // e.g., "https://registry.npmjs.org/@types%2freact-dom" not "@types/react-dom"
                    // We must use the encoded form in both the cache key string AND the metadata URL

                    // Cache with corgiDoc header (for initial requests)
                    cache
                        .put(
                            format!("make-fetch-happen:request-cache:{packument_url}"),
                            packument_url.clone(),
                            &normalized_data,
                            None, // Packuments don't have integrity hashes
                            Some(ReqHeaders {
                                accept: String::from(CORGI_DOC),
                            }),
                        )
                        .map_err(|e| {
                            anyhow!("couldn't insert packument cache entry (corgi) for {package_name}: {e:?}")
                        })?;

                    // Cache with fullDoc header (for workspace/full metadata requests)
                    cache
                        .put(
                            format!("make-fetch-happen:request-cache:{packument_url}"),
                            packument_url.clone(),
                            &normalized_data,
                            None,
                            Some(ReqHeaders {
                                accept: String::from(FULL_DOC),
                            }),
                        )
                        .map_err(|e| {
                            anyhow!("couldn't insert packument cache entry (full) for {package_name}: {e:?}")
                        })?;
            }

            Ok::<_, anyhow::Error>(())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use data_encoding::BASE64;
    use sha2::{Digest, Sha512};

    const URL: &str = "https://registry.npmjs.org/a/-/a-1.0.0.tgz";
    const TARBALL: &[u8] = b"tarball";

    fn lockfile(integrity: &str) -> String {
        format!(
            r#"{{ "lockfileVersion": 3, "packages": {{
                "": {{ "name": "root" }},
                "node_modules/local": {{ "link": true }},
                "node_modules/a": {{ "version": "1.0.0", "resolved": "{URL}"{integrity} }}
            }} }}"#
        )
    }

    fn integrity_of(data: &[u8]) -> String {
        let hash = BASE64.encode(&Sha512::digest(data));
        format!(r#", "integrity": "sha512-{hash}""#)
    }

    fn run(lockfile: &str, fetcher_version: usize, fetch: &Fetch) -> anyhow::Result<Vec<String>> {
        let out = tempfile::tempdir()?;
        let options = Options {
            fetcher_version,
            force_git_deps: false,
            force_empty_cache: false,
        };
        prefetch(lockfile, &options, fetch, out.path())?;
        let mut names: Vec<String> = fs::read_dir(out.path())?
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect::<anyhow::Result<_>>()?;
        names.sort();
        Ok(names)
    }

    fn only_tarball(url: &Url) -> anyhow::Result<Option<Vec<u8>>> {
        Ok((url.as_str() == URL).then(|| TARBALL.to_vec()))
    }

    #[test]
    fn a_resolved_package_is_cached() {
        let lockfile = lockfile(&integrity_of(TARBALL));
        assert_eq!(
            run(&lockfile, 1, &only_tarball).unwrap(),
            ["_cacache", "package-lock.json"]
        );
    }

    #[test]
    fn a_packument_the_registry_does_not_have_is_left_out() {
        let lockfile = lockfile(&integrity_of(TARBALL));
        assert_eq!(
            run(&lockfile, 2, &only_tarball).unwrap(),
            [".fetcher-version", "_cacache", "package-lock.json"]
        );
    }

    /// The hash covers these bytes: upstream writes the keys sorted, as
    /// `serde_json` does without its `preserve_order` feature.
    #[test]
    fn a_packument_keeps_only_what_npm_reads_with_its_keys_sorted() {
        let data = br#"{ "versions": {
            "2.0.0": {},
            "1.0.0": { "version": "1.0.0", "readme": "", "dist": { "tarball": "t", "signatures": [], "integrity": "i" } }
        }, "time": {}, "name": "a" }"#;
        let versions = HashSet::from(["1.0.0".to_string()]);
        assert_eq!(
            String::from_utf8(normalize_packument("a", data, &versions).unwrap()).unwrap(),
            r#"{"name":"a","versions":{"1.0.0":{"dist":{"integrity":"i","tarball":"t"},"version":"1.0.0"}}}"#
        );
    }

    #[test]
    fn a_packument_that_cannot_be_fetched_is_an_error() {
        let fetch = |url: &Url| match only_tarball(url)? {
            None => Err(anyhow!("connection reset")),
            tarball => Ok(tarball),
        };
        let lockfile = lockfile(&integrity_of(TARBALL));
        assert!(run(&lockfile, 2, &fetch).is_err());
    }

    #[test]
    fn a_tarball_must_match_an_integrity_in_the_lockfile() {
        for integrity in [integrity_of(b"other"), String::new()] {
            assert!(run(&lockfile(&integrity), 1, &only_tarball).is_err());
        }
    }
}
