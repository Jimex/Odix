//! `odix-cli user`: the dictionary author's own data (the USER section): list its items, or
//! write one out.

use std::io::Write;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};

use odix_core::user::METHOD_ZSTD;
use odix_core::Odix;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(clap::Subcommand)]
enum Cmd {
    /// List the items: size, stored size and name.
    List {
        odix: PathBuf,
        /// Print the list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Write one item to a file, or to standard output.
    Get {
        odix: PathBuf,
        /// The item's name, as `list` shows it.
        name: String,
        /// The file to write (default: standard output).
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
}

pub fn run(a: Args) -> Result<()> {
    match a.command {
        Cmd::List { odix, json } => {
            let o = Odix::open(&odix).with_context(|| format!("opening {}", odix.display()))?;
            let items = o.user_items()?;
            if json {
                let v: Vec<_> = items
                    .iter()
                    .map(|i| serde_json::json!({"name": i.name, "size": i.size, "stored": i.stored_len, "compressed": i.method == METHOD_ZSTD}))
                    .collect();
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else if items.is_empty() {
                println!("{}: no user data", odix.display());
            } else {
                for i in items {
                    println!("{:>12}  {:>12}  {}", i.size, i.stored_len, i.name);
                }
                let (size, stored): (u64, u64) = items.iter().fold((0, 0), |(a, b), i| (a + i.size, b + i.stored_len as u64));
                println!("{size:>12}  {stored:>12}  {} items (size, stored)", items.len());
            }
        }
        Cmd::Get { odix, name, out } => {
            let o = Odix::open(&odix).with_context(|| format!("opening {}", odix.display()))?;
            let Some(bytes) = o.user_item(&name)? else {
                bail!("{}: no user data item {name:?}", odix.display());
            };
            match out {
                Some(p) => std::fs::write(&p, &bytes).with_context(|| format!("writing {}", p.display()))?,
                None => {
                    let mut w = std::io::stdout().lock();
                    w.write_all(&bytes)?;
                    w.flush()?;
                }
            }
        }
    }
    Ok(())
}
