//! `odix-cli verify`: checks an ODIX file and its resource packages.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{bail, Context, Result};

use mdx::{Inflater, Mdx};
use odix_core::format::resource_zip_uuid;
use odix_core::Odix;
use odix_tools::resources::{for_each_member, zip_comment};

use crate::info::resource_zips;

#[derive(clap::Args)]
pub struct Args {
    odix: PathBuf,
    /// Only the header and the section checksums: don't decode every entry or look up every key.
    #[arg(long)]
    quick: bool,
    /// Don't read the resource ZIPs (their UUID comment is still checked).
    #[arg(long)]
    no_resource_read: bool,
    /// Also check that every key of this MDX finds an entry.
    #[arg(long, value_name = "MDX")]
    against: Option<PathBuf>,
}

#[derive(Default)]
struct Problems {
    count: usize,
    examples: Vec<String>,
}

impl Problems {
    fn add(&mut self, s: String) {
        self.count += 1;
        if self.examples.len() < 20 {
            self.examples.push(s);
        }
    }
}

pub fn run(a: Args) -> Result<()> {
    let start = Instant::now();
    let odix = Odix::open(&a.odix).with_context(|| format!("opening {}", a.odix.display()))?;
    println!("{}: {}, header and section table OK", a.odix.display(), odix.header.format_name());
    let mut p = Problems::default();

    match odix.verify() {
        Ok(()) => println!("  {} section checksums OK", odix.sections.len()),
        Err(e) => p.add(format!("section checksums: {e}")),
    }
    if odix.user_section().is_some() {
        match odix.verify_user_items() {
            Ok(n) => println!("  {n} user data items OK"),
            Err(e) => p.add(format!("user data: {e}")),
        }
    }

    match odix.views() {
        Ok(Some(v)) => println!("  {} views OK", v.0.len()),
        Ok(None) if odix.sections.iter().any(|s| s.kind == odix_core::format::sec::VIEW) => p.add("VIEW is there, but the entries aren't JSON".into()),
        Ok(None) => {}
        Err(e) => p.add(format!("views: {e}")),
    }

    match odix.toc() {
        Ok(Some(t)) => match t.check(odix.entry_count()) {
            Ok(()) => println!("  {} OK", crate::convert::count_trees(t.tree_count() as usize, (t.node_count() - t.tree_count()) as usize)),
            Err(e) => p.add(format!("contents trees: {e}")),
        },
        Ok(None) => {}
        Err(e) => p.add(format!("contents trees: {e}")),
    }

    if !a.quick {
        let n = odix.entry_count();
        let pages = odix.meta.page_count.min(n);
        let (mut keyed, mut unkeyed) = (0usize, 0usize);
        for id in 0..n {
            let hw = match odix.headword(id) {
                Ok(h) => h,
                Err(e) => {
                    p.add(format!("entry {id}: headword: {e}"));
                    continue;
                }
            };
            if let Err(e) = odix.check_entry(id) {
                p.add(format!("entry {id} ({hw:?}): {e}"));
            }
            if id < n - pages {
                if odix.normalize(&hw).is_empty() {
                    unkeyed += 1;
                    continue;
                }
                keyed += 1;
                match odix.lookup(&hw) {
                    Ok(hits) if hits.iter().any(|h| h.entry_id == id) => {}
                    Ok(_) => p.add(format!("lookup {hw:?} misses entry {id}")),
                    Err(e) => p.add(format!("lookup {hw:?}: {e}")),
                }
            }
        }
        println!("  {n} entries decoded; {keyed} headwords found by lookup ({unkeyed} with an empty key, {pages} pages)");

        let mut variants = 0usize;
        let mut vp = Problems::default();
        odix.for_each_variant(|key, id| {
            variants += 1;
            match odix.lookup(key) {
                Ok(hits) if hits.iter().any(|h| h.entry_id == id) => {}
                Ok(_) => vp.add(format!("variant {key:?} misses entry {id}")),
                Err(e) => vp.add(format!("variant {key:?}: {e}")),
            }
        })?;
        println!("  {variants} variant keys checked");
        let mut anchors = 0usize;
        let checked = odix.for_each_anchor(|key, id, a| {
            anchors += 1;
            match (odix.lookup(key), odix.anchor(key, id)) {
                (Ok(hits), Ok(Some(found))) if found == a && hits.iter().any(|h| h.entry_id == id) => {}
                (Err(e), _) | (_, Err(e)) => vp.add(format!("anchor {a:?} of {key:?}: {e}")),
                _ => vp.add(format!("{key:?} misses its anchor {a:?} in entry {id}")),
            }
        });
        if let Err(e) = checked {
            vp.add(format!("anchors: {e}"));
        }
        if anchors > 0 {
            println!("  {anchors} redirect anchors checked");
        }
        p.count += vp.count;
        p.examples.extend(vp.examples);
    }

    let uuid = odix.uuid();
    let zips = resource_zips(&a.odix, &odix);
    for z in &zips {
        if !z.is_file() {
            p.add(format!("resource ZIP {} is missing", z.display()));
            continue;
        }
        match zip_comment(z).map(|c| resource_zip_uuid(&c).map(str::to_owned)) {
            Ok(Some(u)) if u.eq_ignore_ascii_case(&uuid) => {}
            Ok(Some(u)) => p.add(format!("{}: ODIX-UUID={u}, the ODIX file's is {uuid}", z.display())),
            Ok(None) => p.add(format!("{}: no ODIX-UUID comment", z.display())),
            Err(e) => {
                p.add(format!("{}: {e:#}", z.display()));
                continue;
            }
        }
        if !a.no_resource_read {
            let mut files = 0usize;
            match for_each_member(z, |_, _| {
                files += 1;
                Ok(())
            }) {
                Ok(()) => println!("  {}: {files} files read", z.display()),
                Err(e) => p.add(format!("{}: {e:#}", z.display())),
            }
        }
    }
    if zips.is_empty() {
        println!("  no resource ZIP");
    }

    if let Some(mdx_path) = &a.against {
        let m = Mdx::open(mdx_path, Inflater::Libdeflate).with_context(|| format!("opening {}", mdx_path.display()))?;
        let mut missing = vec![false; m.keys.len()];
        let mut n_missing = 0usize;
        for (i, k) in m.keys.iter().enumerate() {
            if !odix.normalize(&k.key).is_empty() && odix.lookup(&k.key)?.is_empty() {
                missing[i] = true;
                n_missing += 1;
            }
        }
        // A redirect whose target isn't in the MDX either was dropped on purpose: only
        // keys of real entries count as problems. Records are read only when keys are missing.
        let mut dangling = 0usize;
        if n_missing > 0 {
            m.for_each_record(|i, b| {
                if missing[i] {
                    if m.record_text(b).trim_start().starts_with("@@@LINK=") {
                        dangling += 1;
                    } else {
                        p.add(format!("MDX key {:?} not found", m.keys[i].key));
                    }
                }
                Ok(())
            })?;
        }
        println!(
            "  {} MDX keys looked up: {} not found, {dangling} more are redirects with no target in the MDX (dropped on purpose)",
            m.keys.len(),
            n_missing - dangling
        );
    }

    println!("  {:.2} s", start.elapsed().as_secs_f64());
    if p.count > 0 {
        for e in &p.examples {
            println!("  problem: {e}");
        }
        bail!("{} problem(s) found", p.count);
    }
    println!("  OK");
    Ok(())
}
