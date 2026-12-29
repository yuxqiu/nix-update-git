use crate::parser::NixNode;
use crate::remote::Remote;
use crate::rules::traits::{CheckResult, UpdateRule};

use super::{extract, resolve};

/// The rule for the derivation functions named `functions` (e.g.
/// `buildGoModule` and `buildGoPackage`): their `version` moves to the
/// newest tag of their `src`'s repository.
pub struct DerivationRule {
    functions: &'static [&'static str],
}

impl DerivationRule {
    #[must_use]
    pub const fn new(functions: &'static [&'static str]) -> Self {
        Self { functions }
    }
}

impl UpdateRule for DerivationRule {
    fn matches(&self, node: &NixNode) -> bool {
        node.kind() == rnix::SyntaxKind::NODE_APPLY
    }

    fn check(&self, node: &NixNode, remote: &dyn Remote) -> CheckResult {
        match extract::try_extract_call(self.functions, node) {
            None => CheckResult::empty(),
            Some(Err(problem)) => CheckResult::of_source(Err(problem), None),
            Some(Ok(call)) => CheckResult::of_source(
                resolve::check(remote, &call),
                Some(call.src.source.repo.display_target()),
            ),
        }
    }
}
