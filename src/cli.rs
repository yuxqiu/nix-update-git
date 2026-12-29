use std::path::PathBuf;

use clap::builder::PossibleValuesParser;
use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};

use crate::rules::{default_rule_ids, rule_value_names};

/// When to colorize output. The same values as `git`'s and `ripgrep`'s
/// `--color`; `Auto` follows `NO_COLOR`/`CLICOLOR` and terminal detection.
#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColorMode {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Parser, Debug)]
#[command(name = "nix-update-git")]
#[command(version = concat!("v", env!("CARGO_PKG_VERSION"), "-", env!("GIT_HASH")))]
#[command(about = "Update git references in Nix flake files and Nix expressions")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,

    /// Colorize the output
    #[arg(long, global = true, value_enum, default_value_t = ColorMode::Auto)]
    pub color: ColorMode,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Show the available updates as a diff, and change nothing
    Check(Selection),

    /// Apply the available updates
    Update {
        #[command(flatten)]
        selection: Selection,

        /// Ask before applying each change
        #[arg(short, long)]
        interactive: bool,
    },

    /// Print the completion script for a shell
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
}

/// Which files and rules a run covers.
#[derive(Args, Debug)]
pub struct Selection {
    /// Nix files, or directories to search for `*.nix` files
    #[arg(value_hint = clap::ValueHint::AnyPath, default_value = ".")]
    pub paths: Vec<PathBuf>,

    /// Rule to run; repeat for several, `all` for every rule
    #[arg(
        long,
        value_name = "RULE",
        action = ArgAction::Append,
        value_parser = PossibleValuesParser::new(rule_value_names()),
        default_values_t = default_rule_ids(),
    )]
    pub rule: Vec<String>,

    /// Also search what git ignores in a searched directory (`.gitignore`,
    /// `.git/info/exclude`, the global excludes file)
    #[arg(long)]
    pub no_ignore: bool,
}
