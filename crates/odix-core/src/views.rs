//! The `VIEW` section: the views of a dictionary whose entries are JSON. One zstd frame, laid out
//! as `TMPL`: u32 part count, then name and text of each part.

use odix_view::Views;

use crate::error::{corrupt, Error, Result};
use crate::varint;

/// The most that the parts may take before compression: more than any views need, so that a damaged
/// file can't ask for more memory than this.
pub const MAX_SIZE: usize = 16 << 20;

/// The payload before compression.
pub fn serialize(v: &Views) -> Vec<u8> {
    let mut out = (v.0.len() as u32).to_le_bytes().to_vec();
    for s in v.0.iter().flat_map(|(name, text)| [name, text]) {
        varint::write(&mut out, s.len() as u64);
        out.extend_from_slice(s.as_bytes());
    }
    out
}

pub(crate) fn read(section: &[u8]) -> Result<Views> {
    let size = match zstd_safe::get_frame_content_size(section) {
        Ok(Some(s)) if s <= MAX_SIZE as u64 => s as usize,
        _ => return corrupt("VIEW is too large or has no content size"),
    };
    let mut buf = Vec::with_capacity(size);
    zstd_safe::decompress(&mut buf, section).map_err(|c| Error::Corrupt(format!("VIEW: {}", zstd_safe::get_error_name(c))))?;
    parse(&buf)
}

fn parse(buf: &[u8]) -> Result<Views> {
    let short = || Error::Corrupt("VIEW is too short".into());
    let n = u32::from_le_bytes(buf.get(..4).ok_or_else(short)?.try_into().unwrap());
    let mut pos = 4;
    let mut text = || -> Result<String> {
        let len = varint::read_usize(buf, &mut pos).map_err(|_| short())?;
        let s = pos.checked_add(len).and_then(|end| buf.get(pos..end)).ok_or_else(short)?;
        pos += len;
        String::from_utf8(s.to_vec()).map_err(|_| Error::Corrupt("VIEW is not UTF-8".into()))
    };
    let mut v = Views::default();
    for _ in 0..n {
        let name = text()?;
        v.0.insert(name, text()?);
    }
    Ok(v)
}

#[test]
fn views_come_back() {
    let v = Views([("entry.html".to_owned(), "<b>{{ headword }}</b>".to_owned()), ("schema.json".to_owned(), "{}".to_owned())].into());
    let b = serialize(&v);
    assert_eq!(parse(&b).unwrap(), v);
    for n in 0..b.len() {
        assert!(parse(&b[..n]).is_err(), "{n}");
    }
}
