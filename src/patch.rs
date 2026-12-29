use crate::rules::Update;
use anyhow::{Result, bail};

/// Splices `updates` into `content`. Two edits of one byte range mean two
/// rules claimed the same text, a bug in nix-update-git.
///
/// # Errors
///
/// Returns an error naming both edits when two of `updates` overlap.
pub fn apply_updates(content: &str, updates: &[Update]) -> Result<String> {
    let mut sorted: Vec<&Update> = updates.iter().collect();
    sorted.sort_by_key(|u| u.range().start);

    for pair in sorted.windows(2) {
        let (first, second) = (pair[0], pair[1]);
        if second.range().start < first.range().end {
            bail!(
                "the edits of {} (bytes {}..{}) and {} (bytes {}..{}) overlap. \
                 This is a bug in nix-update-git v{}-{}: please report it at \
                 https://github.com/yuxqiu/nix-update-git/issues with the file",
                first.field(),
                first.range().start,
                first.range().end,
                second.field(),
                second.range().start,
                second.range().end,
                env!("CARGO_PKG_VERSION"),
                env!("GIT_HASH"),
            );
        }
    }

    let mut result = content.to_string();
    for update in sorted.into_iter().rev() {
        let range = update.range();
        result.replace_range(range.start..range.end, update.replacement());
    }
    Ok(result)
}
