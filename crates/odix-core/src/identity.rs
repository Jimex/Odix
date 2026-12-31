//! Which entry is meant, apart from where it is in one file: what a user's edit is found by.

use crate::error::Result;
use crate::reader::Odix;

/// An entry of a dictionary, to be found again in a later build of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryRef {
    /// As it is displayed, to the byte.
    pub headword: String,
    /// [`Odix::entry_hash`].
    pub hash: String,
    /// 0, unless several entries have this headword and hash: then their number in the file's order.
    pub occurrence: u32,
    /// The entry's place among all entries of its headword. Not part of the identity: it only
    /// helps to propose an entry once the text has changed.
    pub hint: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Found(u32),
    /// The headword has entries, but none with this text; this one is in the place of the old one.
    Changed(u32),
    Gone,
}

impl Odix {
    /// The entries of exactly this headword, in the file's order.
    fn homographs(&self, headword: &str) -> Result<Vec<u32>> {
        let mut ids = Vec::new();
        for h in self.lookup(headword)? {
            if self.headword(h.entry_id)? == headword {
                ids.push(h.entry_id);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    pub fn entry_ref(&self, id: u32) -> Result<EntryRef> {
        let (headword, hash) = (self.headword(id)?, self.entry_hash(id)?);
        let (mut occurrence, mut hint) = (0, 0);
        for x in self.homographs(&headword)?.into_iter().take_while(|&x| x < id) {
            hint += 1;
            occurrence += u32::from(self.entry_hash(x)? == hash);
        }
        Ok(EntryRef { headword, hash, occurrence, hint })
    }

    /// The entry that `r` means in this file.
    pub fn find_entry(&self, r: &EntryRef) -> Result<Found> {
        let ids = self.homographs(&r.headword)?;
        let Some(&last) = ids.last() else { return Ok(Found::Gone) };
        let mut same = Vec::new();
        for &id in &ids {
            if self.entry_hash(id)?.eq_ignore_ascii_case(&r.hash) {
                same.push(id);
            }
        }
        Ok(match same.get(r.occurrence as usize).or(same.last()) {
            Some(&id) => Found::Found(id),
            None => Found::Changed(ids.get(r.hint as usize).copied().unwrap_or(last)),
        })
    }
}
