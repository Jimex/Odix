//! `odix-cli`: the ODIX command-line tool. Each command is a module here; the work itself is
//! in the `odix_tools` library, which the apps' native libraries use too, in `odix_project`
//! and in `odix_workspace`.
#![recursion_limit = "256"]

mod bench;
mod build;
mod convert;
mod export;
mod info;
mod lookup;
mod merge;
mod project;
mod res;
mod solution;
mod user;
mod verify;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "odix-cli", version, about = "Make, check and inspect ODIX dictionaries")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Convert an MDict MDX (and its MDD files) to ODIX, then check the result against the MDX.
    Convert(convert::Args),
    /// Build an ODIX dictionary from MDict source text (the format MdxBuilder reads).
    Build(build::Args),
    /// Write an ODIX dictionary out as MDict source text, with its settings, to edit it or build it again.
    Export(export::Args),
    /// Apply changes (MDict source text or JSON Lines) to an ODIX file and rebuild it.
    Merge(merge::Args),
    /// Dictionary projects, the editable form of a dictionary: import, build and check them.
    Project(project::Args),
    /// Solutions, lists of dictionary projects: build all of them.
    Solution(solution::Args),
    /// Look up a word: the entries found, their base_hash for patches, and optionally their HTML.
    Lookup(lookup::Args),
    /// Resource packages: pack MDD files, ZIPs or folders into a resource ZIP, list, extract or check them.
    Res(res::Args),
    /// The dictionary author's own data (the USER section): list the items or write one out.
    User(user::Args),
    /// Show an ODIX file's header, META, sections and resource packages.
    Info(info::Args),
    /// Check an ODIX file: checksums, every entry, every key and its resource packages.
    Verify(verify::Args),
    /// Time ODIX against an optimized MDX reader on the same dictionary.
    Bench(bench::Args),
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Convert(a) => convert::run(a),
        Command::Build(a) => build::run(a),
        Command::Export(a) => export::run(a),
        Command::Merge(a) => merge::run(a),
        Command::Project(a) => project::run(a),
        Command::Solution(a) => solution::run(a),
        Command::Lookup(a) => lookup::run(a),
        Command::Res(a) => res::run(a),
        Command::User(a) => user::run(a),
        Command::Info(a) => info::run(a),
        Command::Verify(a) => verify::run(a),
        Command::Bench(a) => bench::run(a),
    }
}

/// "12.3 MB"
pub fn mb(b: u64) -> String {
    format!("{:.1} MB", b as f64 / 1048576.0)
}
