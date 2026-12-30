//! MDict's numbered styles, which entries in compact HTML use by markers such as `` `3` ``.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use odix_core::render::markers;
use odix_core::ContentType;
use odix_tools::job::{Job, Meter, Phase};

use crate::error::Result;
use crate::project::{Mode, Project};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// In how many entries each number is used, also numbers without a style.
    pub entries: BTreeMap<u32, usize>,
    /// How many entries use at least one of the numbers asked about.
    pub any_of: usize,
}

/// Which entries use the styles. Reads the project as it is saved, on a connection of its own, so
/// that an editor can go on.
pub fn usage(manifest: &Path, any_of: &BTreeSet<u32>, job: &dyn Job) -> Result<Usage> {
    let mut out = Usage::default();
    let p = Project::open(manifest, Mode::Read)?;
    if p.manifest().dictionary.content != ContentType::HtmlCompact {
        return Ok(out);
    }
    let mut meter = Meter::new(job, Phase::Read, Some(p.db().counts()?.0))?;
    p.db().for_each_built_text(&mut |_, text| {
        meter.add(1)?;
        let used: BTreeSet<u32> = markers(&text).collect();
        out.any_of += !used.is_disjoint(any_of) as usize;
        for n in used {
            *out.entries.entry(n).or_default() += 1;
        }
        Ok(())
    })?;
    meter.finish();
    Ok(out)
}
