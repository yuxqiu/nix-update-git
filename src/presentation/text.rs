use std::fmt::Write as _;

use super::color::{new_line, old_line};
use super::diff::{FileDiff, Hunk};

/// Renders a file's diff as human-readable text, or `None` if there's
/// nothing to show. `- `/`+ ` lines are colored red/green when `color` is `true`.
#[must_use]
pub fn render(diff: &FileDiff, color: bool) -> Option<String> {
    if diff.hunks.is_empty() {
        return None;
    }

    let mut out = diff.path.clone();
    out.push('\n');

    for (i, hunk) in diff.hunks.iter().enumerate() {
        if i > 0 {
            // Separate hunks visually — without this, two hunks with no
            // header (or identical field names) run together with no way
            // to tell where one ends and the next begins.
            out.push('\n');
        }
        if let Some(target) = &hunk.target {
            let _ = writeln!(out, "  {target}");
        }
        out.push_str(&render_changes(hunk, color));
    }

    Some(out.trim_end().to_string())
}

/// The changes of `hunk`, three lines each: the field, `- old` and `+ new`.
#[must_use]
pub fn render_changes(hunk: &Hunk, color: bool) -> String {
    let mut out = String::new();
    for change in &hunk.changes {
        let _ = writeln!(out, "    {}", change.field);
        let _ = writeln!(out, "    {}", old_line(&format!("- {}", change.old), color));
        let _ = writeln!(out, "    {}", new_line(&format!("+ {}", change.new), color));
    }
    out
}

#[cfg(test)]
mod tests {

    use super::render;
    use crate::presentation::diff::{FileDiff, Hunk, LineChange};

    fn hunk(target: Option<&str>, field: &str, old: &str, new: &str) -> Hunk {
        Hunk {
            target: target.map(str::to_string),
            changes: vec![LineChange {
                field: field.to_string(),
                old: old.to_string(),
                new: new.to_string(),
            }],
            updates: Vec::new(),
        }
    }

    #[test]
    fn test_render_no_hunks_returns_none() {
        let diff = FileDiff {
            path: "flake.nix".to_string(),
            hunks: vec![],
        };
        assert_eq!(render(&diff, false), None);
    }

    #[test]
    fn test_render_single_hunk_with_target() {
        let diff = FileDiff {
            path: "flake.nix".to_string(),
            hunks: vec![hunk(
                Some("github.com/foo/mylib"),
                "inputs.foo.ref",
                "\"v1.0.0\"",
                "\"v2.0.0\"",
            )],
        };
        assert_eq!(
            render(&diff, false).unwrap(),
            "flake.nix\n  github.com/foo/mylib\n    inputs.foo.ref\n    - \"v1.0.0\"\n    + \"v2.0.0\""
        );
    }

    #[test]
    fn test_render_single_hunk_without_target_has_no_header() {
        let diff = FileDiff {
            path: "flake.nix".to_string(),
            hunks: vec![hunk(None, "fetchpatch.url", "\"old\"", "\"new\"")],
        };
        assert_eq!(
            render(&diff, false).unwrap(),
            "flake.nix\n    fetchpatch.url\n    - \"old\"\n    + \"new\""
        );
    }

    #[test]
    fn test_render_multiple_hunks_are_separated_by_a_blank_line() {
        let diff = FileDiff {
            path: "flake.nix".to_string(),
            hunks: vec![
                hunk(
                    Some("github.com/foo/mylib"),
                    "inputs.foo.ref",
                    "\"v1.0.0\"",
                    "\"v2.0.0\"",
                ),
                hunk(
                    Some("gitlab.com/bar/otherlib"),
                    "inputs.bar.ref",
                    "\"v0.5.0\"",
                    "\"v1.0.0\"",
                ),
            ],
        };
        let rendered = render(&diff, false).unwrap();
        assert_eq!(
            rendered,
            "flake.nix\n  github.com/foo/mylib\n    inputs.foo.ref\n    - \"v1.0.0\"\n    + \"v2.0.0\"\n\n  gitlab.com/bar/otherlib\n    inputs.bar.ref\n    - \"v0.5.0\"\n    + \"v1.0.0\""
        );
        // Exactly one blank line between the two hunk blocks, none elsewhere.
        assert_eq!(rendered.matches("\n\n").count(), 1);
    }

    #[test]
    fn test_render_two_headerless_hunks_are_still_separated() {
        // Two hunks with no target (e.g. fetchpatch URLs of an unknown host)
        // and identical field names are told apart by the blank line.
        let diff = FileDiff {
            path: "flake.nix".to_string(),
            hunks: vec![
                hunk(None, "fetchpatch.url", "\"a-old\"", "\"a-new\""),
                hunk(None, "fetchpatch.url", "\"b-old\"", "\"b-new\""),
            ],
        };
        let rendered = render(&diff, false).unwrap();
        assert_eq!(rendered.matches("\n\n").count(), 1);
    }

    #[test]
    fn test_render_with_color_wraps_old_new_lines_in_ansi() {
        let diff = FileDiff {
            path: "flake.nix".to_string(),
            hunks: vec![hunk(
                Some("github.com/foo/mylib"),
                "inputs.foo.ref",
                "\"v1.0.0\"",
                "\"v2.0.0\"",
            )],
        };
        let rendered = render(&diff, true).unwrap();
        assert!(rendered.contains("\x1b[31m- \"v1.0.0\"\x1b[0m"));
        assert!(rendered.contains("\x1b[32m+ \"v2.0.0\"\x1b[0m"));
        // The field line and header are left unstyled.
        assert!(rendered.contains("    inputs.foo.ref\n"));
        assert!(rendered.contains("  github.com/foo/mylib\n"));
    }
}
