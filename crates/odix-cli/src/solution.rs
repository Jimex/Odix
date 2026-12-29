//! `odix-cli solution`: Solutions, lists of dictionary projects (docs/project-format.md).

use std::path::PathBuf;

use anyhow::{bail, Result};

use odix_tools::job::NoJob;
use odix_workspace::{Outcome, Workspace};

use crate::project::print_built;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Build All: build every project of a Solution that is marked for it, one after another.
    Build {
        /// The .odixsln file.
        solution: PathBuf,
        /// The build profile for all of them (default: the one the Solution names).
        #[arg(long)]
        profile: Option<String>,
    },
}

pub fn run(a: Args) -> Result<()> {
    match a.command {
        Command::Build { solution, profile } => run_build(solution, profile),
    }
}

fn run_build(solution: PathBuf, profile: Option<String>) -> Result<()> {
    let start = std::time::Instant::now();
    let w = Workspace::open(&solution)?;
    let profile = profile.as_deref().unwrap_or(&w.solution().build_all.profile);
    let total = w.solution().projects.iter().filter(|p| p.build_all).count();
    if total == 0 {
        bail!("no project of {} is marked for Build All", solution.display());
    }
    let mut n = 0;
    let done = w.build_all(Some(profile), &NoJob, &mut |item, outcome| match outcome {
        None => {
            n += 1;
            println!("[{n}/{total}] {}", item.path);
        }
        Some(Outcome::Built(b)) => print_built(b),
        Some(Outcome::Failed(e)) => eprintln!("  error: {e}"),
        Some(Outcome::Skipped) => println!("  skipped {}", item.path),
    });
    let built = done.iter().filter(|(_, o)| matches!(o, Outcome::Built(_))).count();
    println!("Built {built} of {total} projects ({profile}) in {:.2} s", start.elapsed().as_secs_f64());
    if built < total {
        bail!("{} of {total} projects were not built", total - built);
    }
    Ok(())
}
