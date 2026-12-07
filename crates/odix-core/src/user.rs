//! The `USER` section: the dictionary author's own data, as named items the format gives no
//! meaning. Nothing reads it on open; its directory is parsed the first time an item is asked for.
//!
//! Layout (integers little-endian):
//!
//! ```text
//! u32   item count
//! u32   directory length D
//! D     directory, one record per item, in byte order of the names:
//!         varint name length, name (UTF-8)
//!         u8     method: 0 stored, 1 zstd frame
//!         varint offset of the stored bytes, from the start of the data area
//!         varint stored length
//!         varint size (the item's own length)
//!         u64    XXH3-64 of the item's own bytes
//! data area, from 8 + D: the stored bytes of each item, in directory order
//! ```

use std::borrow::Cow;

use crate::error::{corrupt, Error, Result};
use crate::varint;

pub const METHOD_STORED: u8 = 0;
pub const METHOD_ZSTD: u8 = 1;

/// The zstd level a builder uses, and the share of its size an item must save to be kept
/// compressed (zstd level 9 compresses large items at tens of MB a second).
pub const ZSTD_LEVEL: i32 = 9;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserItem {
    pub name: String,
    pub method: u8,
    /// Where the stored bytes are, from the start of the section.
    pub offset: usize,
    pub stored_len: usize,
    pub size: u64,
    pub hash: u64,
}

/// Why a name can't be an item name, or `None` when it can. Names are relative paths with `/`
/// between folders, so that `export` can write each item to a file on any system.
pub fn name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("is empty");
    }
    if name.len() > 1024 {
        return Some("is longer than 1024 bytes");
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
        return Some("has a control character or one of \\ : * ? \" < > |");
    }
    for part in name.split('/') {
        if part.is_empty() {
            return Some("has an empty folder name (a leading, trailing or double /)");
        }
        if part == "." || part == ".." {
            return Some("has a . or .. folder");
        }
        if part.ends_with(' ') || part.ends_with('.') {
            return Some("has a name ending in a space or a dot");
        }
    }
    None
}

/// The section bytes for these items. Names must be unique and valid ([`name_problem`]); each
/// item is compressed with zstd when that saves at least a tenth of its size.
pub fn encode(mut items: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>> {
    items.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    for w in items.windows(2) {
        if w[0].0 == w[1].0 {
            return Err(Error::Unsupported(format!("user data item {:?} given twice", w[0].0)));
        }
    }
    let mut dir = Vec::new();
    let mut data: Vec<u8> = Vec::new();
    for (name, bytes) in &items {
        if let Some(p) = name_problem(name) {
            return Err(Error::Unsupported(format!("user data item name {name:?} {p}")));
        }
        let hash = xxhash_rust::xxh3::xxh3_64(bytes);
        let mut packed = Vec::new();
        if bytes.len() >= 64 {
            let mut c = zstd_safe::CCtx::create();
            let _ = c.set_parameter(zstd_safe::CParameter::CompressionLevel(ZSTD_LEVEL));
            let _ = c.set_parameter(zstd_safe::CParameter::ChecksumFlag(true));
            packed.reserve(zstd_safe::compress_bound(bytes.len()));
            if c.compress2(&mut packed, bytes).is_err() {
                packed.clear();
            }
        }
        let (method, stored): (u8, &[u8]) =
            if !packed.is_empty() && packed.len() <= bytes.len() - bytes.len() / 10 { (METHOD_ZSTD, &packed) } else { (METHOD_STORED, bytes) };
        varint::write(&mut dir, name.len() as u64);
        dir.extend_from_slice(name.as_bytes());
        dir.push(method);
        varint::write(&mut dir, data.len() as u64);
        varint::write(&mut dir, stored.len() as u64);
        varint::write(&mut dir, bytes.len() as u64);
        dir.extend_from_slice(&hash.to_le_bytes());
        data.extend_from_slice(stored);
    }
    let mut out = Vec::with_capacity(8 + dir.len() + data.len());
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    out.extend_from_slice(&(dir.len() as u32).to_le_bytes());
    out.extend_from_slice(&dir);
    out.extend_from_slice(&data);
    Ok(out)
}

/// The directory of a `USER` section.
pub fn parse(sec: &[u8]) -> Result<Vec<UserItem>> {
    if sec.len() < 8 {
        return corrupt("USER too short");
    }
    let count = u32::from_le_bytes(sec[0..4].try_into().unwrap()) as usize;
    let dlen = u32::from_le_bytes(sec[4..8].try_into().unwrap()) as usize;
    let Some(dir) = sec.get(8..8 + dlen) else {
        return corrupt("USER directory out of range");
    };
    let base = 8 + dlen;
    let mut items = Vec::with_capacity(count.min(1 << 16));
    let mut p = 0;
    for _ in 0..count {
        let n = varint::read_usize(dir, &mut p)?;
        let Some(name) = dir.get(p..p + n) else {
            return corrupt("USER name out of range");
        };
        let name = std::str::from_utf8(name).map_err(|_| Error::Corrupt("USER name is not UTF-8".into()))?.to_owned();
        p += n;
        let Some(&method) = dir.get(p) else {
            return corrupt("USER directory truncated");
        };
        p += 1;
        let off = varint::read_usize(dir, &mut p)?;
        let stored_len = varint::read_usize(dir, &mut p)?;
        let size = varint::read(dir, &mut p)?;
        let Some(h) = dir.get(p..p + 8) else {
            return corrupt("USER directory truncated");
        };
        p += 8;
        let offset = base.checked_add(off).filter(|o| o.checked_add(stored_len).map_or(false, |e| e <= sec.len()));
        let Some(offset) = offset else {
            return corrupt(format!("USER item {name:?} out of range"));
        };
        if method == METHOD_STORED && stored_len as u64 != size {
            return corrupt(format!("USER item {name:?}: stored length differs from its size"));
        }
        items.push(UserItem { name, method, offset, stored_len, size, hash: u64::from_le_bytes(h.try_into().unwrap()) });
    }
    Ok(items)
}

/// An item's bytes: borrowed from the mapped file when stored, decompressed otherwise.
pub fn read<'a>(sec: &'a [u8], item: &UserItem) -> Result<Cow<'a, [u8]>> {
    let src = &sec[item.offset..item.offset + item.stored_len];
    match item.method {
        METHOD_STORED => Ok(Cow::Borrowed(src)),
        METHOD_ZSTD => {
            let size = usize::try_from(item.size).map_err(|_| Error::Corrupt(format!("USER item {:?} too large", item.name)))?;
            let mut buf = Vec::with_capacity(size);
            zstd_safe::decompress(&mut buf, src)
                .map_err(|c| Error::Corrupt(format!("USER item {:?}: {}", item.name, zstd_safe::get_error_name(c))))?;
            if buf.len() != size {
                return corrupt(format!("USER item {:?}: wrong size after decompression", item.name));
            }
            Ok(Cow::Owned(buf))
        }
        m => Err(Error::Unsupported(format!("USER item {:?}: method {m}", item.name))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let big = "abc".repeat(1000).into_bytes();
        let mut x = 0x9e3779b97f4a7c15u64;
        let noise: Vec<u8> = (0..500).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect();
        let sec = encode(vec![
            ("z/big.txt".into(), big.clone()),
            ("a.bin".into(), noise.clone()),
            ("empty".into(), Vec::new()),
        ])
        .unwrap();
        let items = parse(&sec).unwrap();
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["a.bin", "empty", "z/big.txt"]);
        assert_eq!(items[0].method, METHOD_STORED);
        assert_eq!(items[2].method, METHOD_ZSTD);
        assert!(items[2].stored_len < 100);
        assert_eq!(&*read(&sec, &items[0]).unwrap(), &noise[..]);
        assert_eq!(&*read(&sec, &items[1]).unwrap(), b"");
        assert_eq!(&*read(&sec, &items[2]).unwrap(), &big[..]);
        assert_eq!(items[2].hash, xxhash_rust::xxh3::xxh3_64(&big));
        // Same input, same bytes.
        assert_eq!(sec, encode(vec![("empty".into(), Vec::new()), ("a.bin".into(), noise), ("z/big.txt".into(), big)]).unwrap());
    }

    #[test]
    fn names() {
        for ok in ["a", "img/x.png", "é/ü.txt", "a b/c"] {
            assert_eq!(name_problem(ok), None, "{ok}");
        }
        for bad in ["", "/a", "a/", "a//b", "../a", "a/./b", "a\\b", "c:x", "a.", "a ", "x\u{1}"] {
            assert!(name_problem(bad).is_some(), "{bad:?}");
        }
        assert!(encode(vec![("a".into(), vec![]), ("a".into(), vec![1])]).is_err());
        assert!(parse(&[1, 0, 0, 0, 0, 0, 0, 0]).is_err());
    }
}
