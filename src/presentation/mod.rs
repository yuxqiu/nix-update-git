mod color;
mod diff;
mod text;

pub use diff::{FileDiff, Hunk, LineChange, sanitize};
pub use text::{render, render_changes};
