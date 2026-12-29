//! The remote answers a snapshot test runs against. By default each fixture
//! replays the answers recorded next to it (`<fixture>.remote.json`), so the
//! suite needs no network and gives the same result every run. With
//! `SNAPSHOT_REMOTE=record` it asks the network and rewrites the recording.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};
use nix_update_git::remote::{GitRef, HashRequest, LiveRemote, Refs, Remote};
use nix_update_git::utils::NarHash;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Default)]
struct Recording {
    /// Repository URL → its refs.
    refs: BTreeMap<String, Vec<GitRef>>,
    /// Every hash asked for, ordered by request.
    hashes: Vec<RecordedHash>,
}

#[derive(Serialize, Deserialize)]
struct RecordedHash {
    request: HashRequest,
    hash: NarHash,
}

impl Recording {
    /// Records `hash` as the answer to `request`, replacing an earlier
    /// answer and keeping the answers ordered by request.
    fn insert_hash(&mut self, request: &HashRequest, hash: &NarHash) {
        self.hashes.retain(|recorded| recorded.request != *request);
        self.hashes.push(RecordedHash {
            request: request.clone(),
            hash: hash.clone(),
        });
        self.hashes.sort_by_cached_key(|recorded| {
            serde_json::to_string(&recorded.request).expect("a request serializes")
        });
    }

    fn save(&self, fixture: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        fs::write(recording_path(fixture), text + "\n")?;
        Ok(())
    }
}

pub fn recording_path(fixture: &Path) -> PathBuf {
    fixture.with_extension("remote.json")
}

/// Whether this run records the answers instead of replaying them.
pub fn recording() -> bool {
    std::env::var("SNAPSHOT_REMOTE").is_ok_and(|v| v == "record")
}

/// Replays a recording; a question it has no answer for is an error.
pub struct Replay(Recording);

impl Replay {
    pub fn load(fixture: &Path) -> Result<Self> {
        let path = recording_path(fixture);
        let text = fs::read_to_string(&path).map_err(|e| {
            anyhow!(
                "{}: {e}; record it with SNAPSHOT_REMOTE=record cargo test --test snapshot",
                path.display()
            )
        })?;
        Ok(Self(serde_json::from_str(&text)?))
    }
}

const NOT_RECORDED: &str = "not in the recording; record it with SNAPSHOT_REMOTE=record";

impl Remote for Replay {
    fn refs(&self, url: &str) -> Result<Arc<Refs>> {
        let refs = self
            .0
            .refs
            .get(url)
            .ok_or_else(|| anyhow!("refs of {url}: {NOT_RECORDED}"))?;
        Ok(Arc::new(Refs::new(refs.clone())))
    }

    fn hash(&self, request: &HashRequest) -> Result<NarHash> {
        self.0
            .hashes
            .iter()
            .find(|recorded| recorded.request == *request)
            .map(|recorded| recorded.hash.clone())
            .ok_or_else(|| anyhow!("hash of {request:?}: {NOT_RECORDED}"))
    }
}

/// Asks the network and keeps every answer it gets, and every question that
/// failed.
#[derive(Default)]
pub struct Recorder {
    live: LiveRemote,
    recording: Mutex<Recording>,
    failures: Mutex<Vec<String>>,
}

impl Recorder {
    /// Writes the recording, unless a question failed: a recording missing an
    /// answer would replay as a different result, so the failures are the
    /// error instead and nothing is written.
    pub fn save(&self, fixture: &Path) -> Result<()> {
        let failures = self.failures.lock().expect("failures lock").join("\n");
        if !failures.is_empty() {
            bail!("not recorded, because a question failed:\n{failures}");
        }
        self.recording.lock().expect("recording lock").save(fixture)
    }

    fn failed(&self, failure: String) {
        self.failures.lock().expect("failures lock").push(failure);
    }
}

impl Remote for Recorder {
    fn refs(&self, url: &str) -> Result<Arc<Refs>> {
        let refs = self
            .live
            .refs(url)
            .inspect_err(|e| self.failed(format!("refs of {url}: {e:#}")))?;
        self.recording
            .lock()
            .expect("recording lock")
            .refs
            .insert(url.to_string(), refs.all().to_vec());
        Ok(refs)
    }

    fn hash(&self, request: &HashRequest) -> Result<NarHash> {
        let hash = self
            .live
            .hash(request)
            .inspect_err(|e| self.failed(format!("hash of {request:?}: {e:#}")))?;
        self.recording
            .lock()
            .expect("recording lock")
            .insert_hash(request, &hash);
        Ok(hash)
    }
}
