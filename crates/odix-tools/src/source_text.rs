//! MDict source text, the format MdxBuilder reads: each entry is a headword line, the
//! entry's lines, then a line holding only `</>`. A body that is `@@@LINK=target` is a
//! redirect. UTF-8 (with or without a BOM) or UTF-16 with a BOM; CRLF or LF.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::convert::{Record, Source};

/// The end-of-entry line.
pub const END: &str = "</>";

struct TextEntry {
    file: u32,
    key: String,
    body: Range<usize>,
}

/// One or more source files read as a [`Source`] for the converter, in file order.
pub struct TextSource {
    texts: Vec<String>,
    entries: Vec<TextEntry>,
    header: BTreeMap<String, String>,
    name: String,
    /// Things worth telling the user that didn't stop the read.
    pub warnings: Vec<String>,
}

/// The text of a source file: UTF-8, or UTF-16 when it starts with a BOM.
pub fn read_text(path: &Path) -> Result<String> {
    decode_text(std::fs::read(path).with_context(|| format!("reading {}", path.display()))?, path)
}

/// The text of a file as [`read_text`] takes it. `path` is for messages.
pub fn decode_text(raw: Vec<u8>, path: &Path) -> Result<String> {
    let utf16 = |be: bool| -> Result<String> {
        let b = &raw[2..];
        if b.len() & 1 == 1 {
            bail!("{}: UTF-16 text with an odd number of bytes", path.display());
        }
        let units = b.chunks_exact(2).map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
        char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .with_context(|| format!("{}: not valid UTF-16", path.display()))
    };
    match raw.as_slice() {
        [0xEF, 0xBB, 0xBF, ..] => String::from_utf8(raw[3..].to_vec()).map_err(|e| not_utf8(path, &raw[3..], e.utf8_error())),
        [0xFF, 0xFE, ..] => utf16(false),
        [0xFE, 0xFF, ..] => utf16(true),
        _ => String::from_utf8(raw).map_err(|e| {
            let err = e.utf8_error();
            not_utf8(path, e.as_bytes(), err)
        }),
    }
}

fn not_utf8(path: &Path, b: &[u8], e: std::str::Utf8Error) -> anyhow::Error {
    let at = e.valid_up_to();
    let line = b[..at].iter().filter(|&&c| c == b'\n').count() + 1;
    anyhow::anyhow!("{}: not UTF-8 (line {line}, byte {at}); save it as UTF-8 or as UTF-16 with a BOM", path.display())
}

/// Lines of `text`: where each starts, where the next one starts, and the line without its break.
fn lines(text: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    let mut pos = 0;
    std::iter::from_fn(move || {
        if pos >= text.len() {
            return None;
        }
        let start = pos;
        let end = text[pos..].find('\n').map_or(text.len(), |i| pos + i);
        pos = (end + 1).min(text.len());
        Some((start, pos, text[start..end].strip_suffix('\r').unwrap_or(&text[start..end])))
    })
}

/// `body` without one trailing line break.
fn trim_break(text: &str, r: Range<usize>) -> Range<usize> {
    let s = &text[r.clone()];
    let cut = if s.ends_with("\r\n") { 2 } else if s.ends_with('\n') { 1 } else { 0 };
    r.start..r.end - cut
}

impl TextSource {
    /// Reads `paths` in order. `header` holds the MDict header attributes the converter
    /// uses (Title, Description, StyleSheet, Compact, Format).
    pub fn open(paths: &[PathBuf], header: BTreeMap<String, String>) -> Result<TextSource> {
        if paths.is_empty() {
            bail!("no source files");
        }
        let mut src = TextSource {
            texts: Vec::new(),
            entries: Vec::new(),
            header,
            name: paths.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect::<Vec<_>>().join(", "),
            warnings: Vec::new(),
        };
        for (fi, path) in paths.iter().enumerate() {
            let text = read_text(path)?;
            let fname = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let mut cur: Option<(String, usize, usize)> = None; // key, body start, headword line number
            let mut empty = 0usize;
            for (n, (start, next, line)) in lines(&text).enumerate() {
                match &cur {
                    None => {
                        let key = line.trim();
                        if key.is_empty() {
                            continue;
                        }
                        if key == END {
                            src.warnings.push(format!("{fname} line {}: a {END} line without an entry", n + 1));
                            continue;
                        }
                        cur = Some((key.to_owned(), next, n + 1));
                    }
                    Some((key, body_start, _)) => {
                        if line.trim_end() == END {
                            let body = trim_break(&text, *body_start..start);
                            if body.is_empty() {
                                empty += 1;
                            }
                            src.entries.push(TextEntry { file: fi as u32, key: key.clone(), body });
                            cur = None;
                        }
                    }
                }
            }
            if let Some((key, body_start, line_no)) = cur {
                src.warnings.push(format!("{fname}: the last entry ({key:?}, line {line_no}) has no {END} line; it was kept"));
                let body = trim_break(&text, body_start..text.len());
                src.entries.push(TextEntry { file: fi as u32, key, body });
            }
            if empty > 0 {
                src.warnings.push(format!("{fname}: {empty} entries have an empty body"));
            }
            src.texts.push(text);
        }
        if src.entries.is_empty() {
            bail!("no entries found: an entry is a headword line, its text, then a line holding only {END}");
        }
        Ok(src)
    }

    pub fn body(&self, i: usize) -> &str {
        let e = &self.entries[i];
        &self.texts[e.file as usize][e.body.clone()]
    }
}

impl Source for TextSource {
    fn len(&self) -> usize {
        self.entries.len()
    }
    fn key(&self, i: usize) -> &str {
        &self.entries[i].key
    }
    fn header(&self) -> &BTreeMap<String, String> {
        &self.header
    }
    fn for_each_record(&self, f: &mut dyn FnMut(usize, Record) -> Result<()>) -> Result<()> {
        for i in 0..self.entries.len() {
            f(i, Record::MDict(self.body(i).to_owned()))?;
        }
        Ok(())
    }
    fn file_name(&self) -> String {
        self.name.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(text: &[u8]) -> TextSource {
        let p = std::env::temp_dir().join(format!("odix-src-{}-{}.txt", std::process::id(), text.len()));
        std::fs::write(&p, text).unwrap();
        let s = TextSource::open(&[p.clone()], BTreeMap::new()).unwrap();
        std::fs::remove_file(&p).unwrap();
        s
    }

    #[test]
    fn reads_entries() {
        let s = open(b"apple\r\n<b>apple</b>\r\nline 2\r\n</>\r\n\r\nApples\r\n@@@LINK=apple\r\n</>\r\nbanana\n<i>b</i>\n</>\nempty\n</>\nlast\nno end");
        let got: Vec<(&str, &str)> = (0..s.len()).map(|i| (s.key(i), s.body(i))).collect();
        assert_eq!(
            got,
            [("apple", "<b>apple</b>\r\nline 2"), ("Apples", "@@@LINK=apple"), ("banana", "<i>b</i>"), ("empty", ""), ("last", "no end")]
        );
        assert_eq!(s.warnings.len(), 2, "{:?}", s.warnings);
    }

    #[test]
    fn utf16_and_bom() {
        let mut b = vec![0xFF, 0xFE];
        for u in "词\r\n释义\r\n</>\r\n".encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        let s = open(&b);
        assert_eq!((s.key(0), s.body(0)), ("词", "释义"));
        let s = open("\u{feff}x\nbody\n</>\n".as_bytes());
        assert_eq!((s.key(0), s.body(0)), ("x", "body"));
    }

    #[test]
    fn refuses_other_encodings() {
        let p = std::env::temp_dir().join(format!("odix-src-gbk-{}.txt", std::process::id()));
        std::fs::write(&p, b"ok\nfine\n</>\n\xb4\xca\n</>\n").unwrap();
        let e = TextSource::open(&[p.clone()], BTreeMap::new()).err().unwrap().to_string();
        std::fs::remove_file(&p).unwrap();
        assert!(e.contains("not UTF-8 (line 4"), "{e}");
    }
}
