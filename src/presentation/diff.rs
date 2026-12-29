use crate::checker::FileResult;
use crate::rules::Update;

/// A diff-style view of the updates found in one file, independent of which
/// rule produced them.
///
/// Every string in it is made safe to print when it is
/// built (`sanitize`), since each comes from a file, a path or a remote.
pub struct FileDiff {
    pub path: String,
    pub hunks: Vec<Hunk>,
}

/// One atomically-applied group of changes (mirrors `UpdateGroup`).
pub struct Hunk {
    pub target: Option<String>,
    pub changes: Vec<LineChange>,
    pub updates: Vec<Update>,
}

/// One field's old/new value, resolved once from the source text.
pub struct LineChange {
    pub field: String,
    pub old: String,
    pub new: String,
}

/// Text from the nix file or an upstream git remote, made safe to print.
///
/// A whitespace control character (newline, tab, carriage return) becomes
/// a space, so lines stay apart; any other control character, such as the
/// ESC byte that starts ANSI/CSI escape sequences, is dropped.
#[must_use]
pub fn sanitize(s: &str) -> String {
    s.chars()
        .filter_map(|c| match c {
            c if c.is_whitespace() && c.is_control() => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

impl FileDiff {
    #[must_use]
    pub fn from_result(fr: &FileResult) -> Self {
        let hunks = fr
            .groups
            .iter()
            .map(|group| {
                let changes = group
                    .updates
                    .iter()
                    .map(|u| LineChange {
                        field: sanitize(u.field()),
                        old: sanitize(&fr.content[u.range().start..u.range().end]),
                        new: sanitize(u.replacement()),
                    })
                    .collect();
                Hunk {
                    target: group.target.as_deref().map(sanitize),
                    changes,
                    updates: group.updates.clone(),
                }
            })
            .collect();

        Self {
            path: sanitize(&fr.file_path.display().to_string()),
            hunks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_strips_escape_and_control_chars() {
        assert_eq!(sanitize("v1.0\u{1b}[31mFAKE\u{1b}[0m"), "v1.0[31mFAKE[0m");
        assert_eq!(sanitize("plain-value"), "plain-value");
        assert_eq!(sanitize("has\ttab\nand\rcr"), "has tab and cr");
    }
}
