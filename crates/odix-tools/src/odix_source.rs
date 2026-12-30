//! An ODIX file as a converter source, to import its entries elsewhere.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result};

use odix_core::Odix;

use crate::convert::{Link, Record, Source};
use crate::export::SourceMeta;

/// The entries of an ODIX file as they are stored, which is without the shared markup in its
/// templates, and its redirects. Pages are left out, because no headword leads to them.
///
/// The file knows where a redirect ends, but not the redirects in between. One that leads to a
/// single entry of several with the same headword becomes one to the headword.
pub struct OdixSource {
    pub odix: Odix,
    /// The entries, then the redirects.
    keys: Vec<String>,
    /// By redirect, the entry it leads to and the anchor there.
    targets: Vec<(u32, Option<String>)>,
    header: BTreeMap<String, String>,
    name: String,
    /// How many pages the file has.
    pub pages: u32,
    /// Redirects that lead to a single entry of several in the file.
    pub single: usize,
}

impl OdixSource {
    pub fn open(path: &Path) -> Result<OdixSource> {
        let odix = Odix::open(path).with_context(|| format!("opening {}", path.display()))?;
        let pages = odix.meta.page_count.min(odix.entry_count());
        let entries = odix.entry_count() - pages;
        let mut keys = (0..entries).map(|id| Ok(odix.headword(id)?)).collect::<Result<Vec<String>>>()?;
        let mut homographs: HashMap<&str, usize> = HashMap::new();
        keys.iter().for_each(|k| *homographs.entry(k).or_default() += 1);
        // How many entries of its headword each redirect reaches; one for each headword is enough.
        let mut found = odix.redirects()?;
        found.retain(|(k, id, _)| *id < entries && *k != keys[*id as usize]);
        let headword = |id: u32| keys[id as usize].as_str();
        let mut reached: HashMap<(&str, &str), (u32, usize)> = HashMap::new();
        for (k, id, _) in &found {
            reached.entry((k, headword(*id))).or_insert((*id, 0)).1 += 1;
        }
        let single = reached.iter().filter(|((_, h), (_, n))| *n < homographs[h]).count();
        let first: Vec<bool> = found.iter().map(|(k, id, _)| reached[&(k.as_str(), headword(*id))].0 == *id).collect();
        let (more, targets): (Vec<String>, Vec<_>) = found.into_iter().zip(first).filter(|(_, first)| *first).map(|((k, id, anchor), _)| (k, (id, anchor))).unzip();
        keys.extend(more);
        let header = SourceMeta::from_odix(&odix, false).to_header();
        Ok(OdixSource { odix, keys, targets, header, name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(), pages, single })
    }
}

impl Source for OdixSource {
    fn len(&self) -> usize {
        self.keys.len()
    }
    fn key(&self, i: usize) -> &str {
        &self.keys[i]
    }
    fn header(&self) -> &BTreeMap<String, String> {
        &self.header
    }
    fn for_each_record(&self, f: &mut dyn FnMut(usize, Record) -> Result<()>) -> Result<()> {
        let entries = self.keys.len() - self.targets.len();
        for i in 0..entries {
            f(i, Record::Finished(String::from_utf8_lossy(&self.odix.entry_raw(i as u32)?).into_owned()))?;
        }
        self.targets.iter().enumerate().try_for_each(|(i, (t, anchor))| {
            let to = self.keys[*t as usize].clone();
            f(entries + i, match anchor {
                Some(a) => Record::Anchored(Link::Headword(to), a.clone()),
                None => Record::Redirect(to),
            })
        })
    }
    fn file_name(&self) -> String {
        self.name.clone()
    }
}
