use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::parser::NixFile;
use crate::patch::apply_updates;
use crate::remote::Remote;
use crate::rules::{Problem, RuleRegistry, Update, UpdateGroup};

/// What checking one file found: its content, the update groups of its
/// sources, and the sources that could not be checked.
pub struct FileResult {
    pub file_path: PathBuf,
    pub content: String,
    pub groups: Vec<UpdateGroup>,
    pub problems: Vec<Problem>,
}

impl FileResult {
    #[must_use]
    pub fn all_updates(&self) -> Vec<Update> {
        self.groups
            .iter()
            .flat_map(|group| &group.updates)
            .cloned()
            .collect()
    }
}

/// # Errors
///
/// Returns an error if `file_path` cannot be read or fails to parse as Nix,
/// or if two of the updates found overlap (a bug in a rule), so `check`
/// fails whenever `update` could not write the file.
pub fn check_file(
    file_path: &Path,
    registry: &RuleRegistry,
    remote: &dyn Remote,
) -> Result<FileResult> {
    let content = fs::read_to_string(file_path)
        .with_context(|| format!("{}: could not read", file_path.display()))?;
    let nix_file = NixFile::parse(&content)
        .with_context(|| format!("{}: could not parse", file_path.display()))?;
    let (groups, problems) = registry.check_all(&nix_file.root_node(), remote);
    let result = FileResult {
        file_path: file_path.to_path_buf(),
        content,
        groups,
        problems,
    };
    apply_updates(&result.content, &result.all_updates())
        .with_context(|| format!("{}", file_path.display()))?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::{NixNode, TextRange};
    use crate::remote::{HashRequest, Refs};
    use crate::rules::{CheckResult, UpdateRule};

    /// Writes `replacement` over bytes `0..2` of the file.
    struct OverwriteStart(&'static str);

    impl UpdateRule for OverwriteStart {
        fn matches(&self, node: &NixNode) -> bool {
            node.kind() == rnix::SyntaxKind::NODE_ROOT
        }
        fn check(&self, _: &NixNode, _: &dyn Remote) -> CheckResult {
            CheckResult::of_source(
                Ok(vec![Update::string_literal(
                    self.0,
                    "k",
                    self.0,
                    TextRange { start: 0, end: 2 },
                )]),
                None,
            )
        }
    }

    struct NoRemote;

    impl Remote for NoRemote {
        fn refs(&self, _: &str) -> Result<std::sync::Arc<Refs>> {
            unreachable!("the rules here ask nothing")
        }
        fn hash(&self, _: &HashRequest) -> Result<nix_prefetch_git::NarHash> {
            unreachable!("the rules here ask nothing")
        }
    }

    #[test]
    fn overlapping_updates_fail_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.nix");
        fs::write(&path, "{ }").unwrap();
        let mut registry = RuleRegistry::new();
        registry.register_boxed(Box::new(OverwriteStart("first")));
        registry.register_boxed(Box::new(OverwriteStart("second")));
        let error = check_file(&path, &registry, &NoRemote).err().unwrap();
        assert!(format!("{error:#}").contains("overlap"), "{error:#}");
    }
}
