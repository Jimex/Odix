//! MDict MDX/MDD reader, versions 1.2 and 2.0.
//!
//! Opening parses the header and decompresses every key block into memory,
//! as MDict readers do. Records are read by decompressing their record block.
//! Files encrypted with a registration code (Encrypted bit 0) are refused;
//! key-index encryption (bit 1) is handled.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use rayon::prelude::*;
use memmap2::Mmap;
use ripemd::{Digest, Ripemd128};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf16Le,
    Gb18030,
    Big5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inflater {
    /// flate2 (miniz_oxide), as a plain reader would use.
    Standard,
    /// libdeflate, the usual speed fix.
    Libdeflate,
}

#[derive(Clone, Debug)]
pub struct KeyEntry {
    /// Offset of the record in the decompressed record stream.
    pub offset: u64,
    pub key: String,
    /// The key's raw bytes in the file's encoding, for sort checks.
    pub raw: Vec<u8>,
}

#[derive(Clone, Copy, Debug)]
pub struct RecordBlock {
    pub comp_size: u64,
    pub decomp_size: u64,
    pub file_offset: u64,
    pub decomp_offset: u64,
}

/// One key block as listed in the key block index, for readers that keep
/// only the index in memory and decompress key blocks on demand (as
/// DictTango's MDict reader does).
#[derive(Clone, Debug)]
pub struct KeyBlockInfo {
    pub first: String,
    pub last: String,
    pub file_offset: usize,
    pub comp_size: usize,
    pub decomp_size: usize,
}

pub struct Mdx {
    pub header: BTreeMap<String, String>,
    pub is_mdd: bool,
    pub v2: bool,
    pub encoding: TextEncoding,
    pub keys: Vec<KeyEntry>,
    pub record_blocks: Vec<RecordBlock>,
    pub total_record_size: u64,
    pub key_block_count: usize,
    pub key_blocks: Vec<KeyBlockInfo>,
    /// Sorted, distinct record offsets, for finding where a record ends.
    record_starts: Vec<u64>,
    data: Mmap,
    pub inflater: Inflater,
}

fn be_u64(b: &[u8], o: usize) -> u64 {
    u64::from_be_bytes(b[o..o + 8].try_into().unwrap())
}
fn be_u32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(b[o..o + 4].try_into().unwrap())
}
fn be_u16(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes(b[o..o + 2].try_into().unwrap())
}

fn unescape_attr(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&")
}

/// Decrypts the key block index (Encrypted bit 1).
fn decrypt_key_info(block: &[u8]) -> Vec<u8> {
    let mut seed = block[4..8].to_vec();
    seed.extend_from_slice(&0x3695u32.to_le_bytes());
    let key = Ripemd128::digest(&seed);
    let mut out = block[..8].to_vec();
    let mut previous: u8 = 0x36;
    for (i, &b) in block[8..].iter().enumerate() {
        let t = (b >> 4) | (b << 4);
        let t = t ^ previous ^ (i as u8) ^ key[i % key.len()];
        previous = b;
        out.push(t);
    }
    out
}

fn parse_key_block(block: &[u8], v2: bool, encoding: TextEncoding, keys: &mut Vec<KeyEntry>) {
    let utf16 = encoding == TextEncoding::Utf16Le;
    let unit = if utf16 { 2 } else { 1 };
    let mut i = 0usize;
    let id_len = if v2 { 8 } else { 4 };
    while i + id_len <= block.len() {
        let offset = if v2 { be_u64(block, i) } else { be_u32(block, i) as u64 };
        i += id_len;
        let start = i;
        if utf16 {
            while i + 1 < block.len() && !(block[i] == 0 && block[i + 1] == 0) {
                i += 2;
            }
        } else {
            while i < block.len() && block[i] != 0 {
                i += 1;
            }
        }
        let raw = block[start..i].to_vec();
        i += unit;
        let key = decode_text(encoding, &raw);
        keys.push(KeyEntry { offset, key, raw });
    }
}

pub fn decompress_block(block: &[u8], decomp_size: usize, inflater: Inflater) -> Result<Vec<u8>> {
    if block.len() < 8 {
        bail!("compressed block too short");
    }
    let kind = u32::from_le_bytes(block[0..4].try_into().unwrap());
    let data = &block[8..];
    match kind {
        0 => Ok(data.to_vec()),
        1 => {
            let mut cur = std::io::Cursor::new(data);
            lzokay_native::decompress(&mut cur, Some(decomp_size)).map_err(|e| anyhow!("LZO: {e:?}"))
        }
        2 => match inflater {
            Inflater::Standard => {
                let mut out = Vec::with_capacity(decomp_size);
                flate2::read::ZlibDecoder::new(data).read_to_end(&mut out).context("zlib")?;
                Ok(out)
            }
            Inflater::Libdeflate => {
                let mut out = vec![0u8; decomp_size];
                let mut d = libdeflater::Decompressor::new();
                let n = d.zlib_decompress(data, &mut out).map_err(|e| anyhow!("libdeflate: {e:?}"))?;
                out.truncate(n);
                Ok(out)
            }
        },
        k => bail!("unknown block compression {k}"),
    }
}

impl Mdx {
    pub fn open(path: impl AsRef<Path>, inflater: Inflater) -> Result<Mdx> {
        let path = path.as_ref();
        let is_mdd = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mdd"));
        let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let data = unsafe { Mmap::map(&f)? };
        let d: &[u8] = &data;

        // Header: u32 BE length, UTF-16LE XML, adler32.
        let hlen = be_u32(d, 0) as usize;
        let hbytes = &d[4..4 + hlen];
        let htext = String::from_utf16_lossy(
            &hbytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>(),
        );
        let re = regex::Regex::new(r#"(?s)(\w+)="(.*?)""#).unwrap();
        let header: BTreeMap<String, String> =
            re.captures_iter(&htext).map(|c| (c[1].to_string(), unescape_attr(&c[2]))).collect();
        let mut pos = 4 + hlen + 4;

        let version: f32 = header.get("GeneratedByEngineVersion").and_then(|v| v.trim().parse().ok()).unwrap_or(2.0);
        if version >= 3.0 {
            bail!("MDict 3.0 files are not supported");
        }
        let v2 = version >= 2.0;
        let encrypted: u32 = match header.get("Encrypted").map(|s| s.as_str()) {
            None | Some("No") | Some("") => 0,
            Some("Yes") => 1,
            Some(s) => s.parse().unwrap_or(0),
        };
        if encrypted & 1 != 0 {
            bail!("this file needs a registration code (Encrypted bit 0)");
        }
        let encoding = if is_mdd {
            TextEncoding::Utf16Le
        } else {
            match header.get("Encoding").map(|s| s.to_ascii_uppercase()).as_deref() {
                Some("GBK") | Some("GB2312") | Some("GB18030") => TextEncoding::Gb18030,
                Some("BIG5") => TextEncoding::Big5,
                Some("UTF-16") | Some("") => TextEncoding::Utf16Le,
                _ => TextEncoding::Utf8,
            }
        };
        let utf16 = encoding == TextEncoding::Utf16Le;

        // Key section header.
        let (num_key_blocks, _num_entries, key_info_decomp, key_info_size, key_blocks_size);
        if v2 {
            num_key_blocks = be_u64(d, pos) as usize;
            _num_entries = be_u64(d, pos + 8);
            key_info_decomp = be_u64(d, pos + 16) as usize;
            key_info_size = be_u64(d, pos + 24) as usize;
            key_blocks_size = be_u64(d, pos + 32) as usize;
            pos += 40 + 4;
        } else {
            num_key_blocks = be_u32(d, pos) as usize;
            _num_entries = be_u32(d, pos + 4) as u64;
            key_info_decomp = 0;
            key_info_size = be_u32(d, pos + 8) as usize;
            key_blocks_size = be_u32(d, pos + 12) as usize;
            pos += 16;
        }

        // Key block index: compressed and encrypted sizes of each key block.
        let info_raw = &d[pos..pos + key_info_size];
        pos += key_info_size;
        let info: Vec<u8> = if v2 {
            let block = if encrypted & 2 != 0 { decrypt_key_info(info_raw) } else { info_raw.to_vec() };
            decompress_block(&block, key_info_decomp, Inflater::Standard).context("key block index")?
        } else {
            info_raw.to_vec()
        };
        let mut key_block_sizes = Vec::with_capacity(num_key_blocks);
        let mut key_text: Vec<(String, String)> = Vec::with_capacity(num_key_blocks);
        let mut ip = 0usize;
        let term = if v2 { 1 } else { 0 };
        let unit = if utf16 { 2 } else { 1 };
        for _ in 0..num_key_blocks {
            if v2 {
                ip += 8;
                let fs = be_u16(&info, ip) as usize;
                let first = decode_text(encoding, &info[ip + 2..ip + 2 + fs * unit]);
                ip += 2 + (fs + term) * unit;
                let ls = be_u16(&info, ip) as usize;
                let last = decode_text(encoding, &info[ip + 2..ip + 2 + ls * unit]);
                ip += 2 + (ls + term) * unit;
                let comp = be_u64(&info, ip) as usize;
                let decomp = be_u64(&info, ip + 8) as usize;
                ip += 16;
                key_block_sizes.push((comp, decomp));
                key_text.push((first, last));
            } else {
                ip += 4;
                let fs = info[ip] as usize;
                let first = decode_text(encoding, &info[ip + 1..ip + 1 + fs * unit]);
                ip += 1 + fs * unit;
                let ls = info[ip] as usize;
                let last = decode_text(encoding, &info[ip + 1..ip + 1 + ls * unit]);
                ip += 1 + ls * unit;
                let comp = be_u32(&info, ip) as usize;
                let decomp = be_u32(&info, ip + 4) as usize;
                ip += 8;
                key_block_sizes.push((comp, decomp));
                key_text.push((first, last));
            }
        }

        // Key blocks.
        let mut keys = Vec::new();
        let mut key_blocks = Vec::with_capacity(num_key_blocks);
        let mut kp = pos;
        for (&(comp, decomp), (first, last)) in key_block_sizes.iter().zip(key_text) {
            let block = decompress_block(&d[kp..kp + comp], decomp, inflater).context("key block")?;
            key_blocks.push(KeyBlockInfo { first, last, file_offset: kp, comp_size: comp, decomp_size: decomp });
            kp += comp;
            parse_key_block(&block, v2, encoding, &mut keys);
        }
        pos += key_blocks_size;

        // Record section.
        let (num_rec_blocks, rec_info_size, word) = if v2 {
            let n = be_u64(d, pos) as usize;
            let info = be_u64(d, pos + 16) as usize;
            pos += 32;
            (n, info, 8)
        } else {
            let n = be_u32(d, pos) as usize;
            let info = be_u32(d, pos + 8) as usize;
            pos += 16;
            (n, info, 4)
        };
        let mut record_blocks = Vec::with_capacity(num_rec_blocks);
        let mut file_offset = (pos + rec_info_size) as u64;
        let mut decomp_offset = 0u64;
        for i in 0..num_rec_blocks {
            let o = pos + i * 2 * word;
            let (comp, decomp) = if v2 {
                (be_u64(d, o), be_u64(d, o + 8))
            } else {
                (be_u32(d, o) as u64, be_u32(d, o + 4) as u64)
            };
            record_blocks.push(RecordBlock { comp_size: comp, decomp_size: decomp, file_offset, decomp_offset });
            file_offset += comp;
            decomp_offset += decomp;
        }
        let mut record_starts: Vec<u64> = keys.iter().map(|k| k.offset).collect();
        record_starts.sort_unstable();
        record_starts.dedup();
        drop(f);
        Ok(Mdx {
            header,
            is_mdd,
            v2,
            encoding,
            keys,
            record_blocks,
            total_record_size: decomp_offset,
            key_block_count: num_key_blocks,
            key_blocks,
            record_starts,
            data,
            inflater,
        })
    }

    /// One key block, decompressed but not parsed.
    pub fn key_block_bytes(&self, i: usize) -> Result<Vec<u8>> {
        let b = &self.key_blocks[i];
        decompress_block(&self.data[b.file_offset..b.file_offset + b.comp_size], b.decomp_size, self.inflater)
    }

    /// Decompresses and parses one key block, as an on-demand reader does.
    pub fn read_key_block(&self, i: usize, out: &mut Vec<KeyEntry>) -> Result<()> {
        let b = &self.key_blocks[i];
        let block = decompress_block(&self.data[b.file_offset..b.file_offset + b.comp_size], b.decomp_size, self.inflater)?;
        parse_key_block(&block, self.v2, self.encoding, out);
        Ok(())
    }

    pub fn header_flag(&self, name: &str) -> bool {
        self.header.get(name).is_some_and(|v| v.eq_ignore_ascii_case("yes"))
    }

    /// The record of key `i`: [offset, end) in the decompressed stream.
    pub fn record_range(&self, i: usize) -> (u64, u64) {
        let start = self.keys[i].offset;
        let p = self.record_starts.partition_point(|&s| s <= start);
        let end = self.record_starts.get(p).copied().unwrap_or(self.total_record_size);
        (start, end)
    }

    pub fn block_for(&self, offset: u64) -> usize {
        self.record_blocks.partition_point(|b| b.decomp_offset <= offset).saturating_sub(1)
    }

    pub fn read_block(&self, bi: usize) -> Result<Vec<u8>> {
        let b = self.record_blocks[bi];
        let src = &self.data[b.file_offset as usize..(b.file_offset + b.comp_size) as usize];
        decompress_block(src, b.decomp_size as usize, self.inflater)
    }

    /// Reads the bytes [start, end) of the record stream, decompressing the
    /// blocks it covers. `cache` holds the most recently used block.
    pub fn read_range(&self, start: u64, end: u64, cache: &mut Option<(usize, Vec<u8>)>) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity((end - start) as usize);
        let mut pos = start;
        while pos < end {
            let bi = self.block_for(pos);
            if cache.as_ref().map(|c| c.0) != Some(bi) {
                *cache = Some((bi, self.read_block(bi)?));
            }
            let (_, data) = cache.as_ref().unwrap();
            let b = self.record_blocks[bi];
            let a = (pos - b.decomp_offset) as usize;
            let z = ((end.min(b.decomp_offset + b.decomp_size)) - b.decomp_offset) as usize;
            if a >= data.len() || z > data.len() {
                bail!("record outside its block");
            }
            out.extend_from_slice(&data[a..z]);
            pos = b.decomp_offset + z as u64;
        }
        Ok(out)
    }

    /// Calls `f(key index, record bytes)` for every key, in record order,
    /// decompressing each record block once.
    pub fn for_each_record(&self, mut f: impl FnMut(usize, &[u8]) -> Result<()>) -> Result<()> {
        let mut order: Vec<usize> = (0..self.keys.len()).collect();
        order.sort_by_key(|&i| (self.keys[i].offset, i));
        let mut cache: Option<(usize, Vec<u8>)> = None;
        let mut last = None;
        for i in order {
            let (a, b) = self.record_range(i);
            let rec = self.read_range(a, b, &mut cache)?;
            f(i, &rec)?;
            // Records come in file order: a block left behind is not read again.
            let now = cache.as_ref().map(|c| c.0);
            if now != last {
                if let Some(bi) = last {
                    self.release_block(bi);
                }
                last = now;
            }
        }
        if let Some(bi) = last {
            self.release_block(bi);
        }
        Ok(())
    }

    /// [`Mdx::for_each_record`] with the blocks decompressed and each record
    /// passed through `decode` on worker threads, about `ROUND` bytes ahead of
    /// `f`. `f` gets the records in the same order as `for_each_record`.
    pub fn for_each_record_par<T: Send>(&self, decode: impl Fn(&[u8]) -> T + Sync, mut f: impl FnMut(usize, T) -> Result<()>) -> Result<()> {
        /// Record bytes per task: a block shared by two tasks is decompressed twice.
        const CHUNK: u64 = 512 << 10;
        /// Record bytes decoded at a time; one round waits while `f` takes the previous one.
        const ROUND: u64 = 8 << 20;
        let mut order: Vec<usize> = (0..self.keys.len()).collect();
        order.sort_by_key(|&i| (self.keys[i].offset, i));
        // Rounds of chunks of consecutive records (ranges of `order`).
        let mut rounds: Vec<Vec<std::ops::Range<usize>>> = Vec::new();
        let (mut round, mut round_bytes) = (Vec::new(), 0u64);
        let (mut start, mut bytes) = (0usize, 0u64);
        for (k, &i) in order.iter().enumerate() {
            let (a, b) = self.record_range(i);
            bytes += b - a;
            if bytes >= CHUNK || k + 1 == order.len() {
                round.push(start..k + 1);
                round_bytes += bytes;
                (start, bytes) = (k + 1, 0);
                if round_bytes >= ROUND || k + 1 == order.len() {
                    rounds.push(std::mem::take(&mut round));
                    round_bytes = 0;
                }
            }
        }
        let order = &order;
        let decode = &decode;
        std::thread::scope(|scope| -> Result<()> {
            let (tx, rx) = std::sync::mpsc::sync_channel::<Result<Vec<Vec<(usize, T)>>>>(1);
            scope.spawn(move || {
                let mut released = 0usize;
                for round in rounds {
                    let decoded: Result<Vec<Vec<(usize, T)>>> = round
                        .par_iter()
                        .map(|c| {
                            let mut cache: Option<(usize, Vec<u8>)> = None;
                            order[c.clone()]
                                .iter()
                                .map(|&i| {
                                    let (a, b) = self.record_range(i);
                                    Ok((i, decode(&self.read_range(a, b, &mut cache)?)))
                                })
                                .collect()
                        })
                        .collect();
                    let failed = decoded.is_err();
                    // Blocks before the one this round ends in are not read again.
                    if let Some(&last) = round.last().and_then(|c| order[c.clone()].last()) {
                        let end = self.block_for(self.keys[last].offset);
                        for bi in released..end {
                            self.release_block(bi);
                        }
                        released = released.max(end);
                    }
                    // A closed channel means `f` failed: stop.
                    if tx.send(decoded).is_err() || failed {
                        return;
                    }
                }
                for bi in released..self.record_blocks.len() {
                    self.release_block(bi);
                }
            });
            for round in rx {
                for chunk in round? {
                    for (i, t) in chunk {
                        f(i, t)?;
                    }
                }
            }
            Ok(())
        })
    }

    /// Lets the OS drop the mapped pages of a compressed record block from this
    /// process (they stay in the page cache), so reading a large file from start
    /// to end does not leave all of it counted as resident.
    pub fn release_block(&self, bi: usize) {
        #[cfg(unix)]
        {
            let b = self.record_blocks[bi];
            // SAFETY: the mapping is read-only and file-backed: dropped pages are
            // read again from the file if they are touched later.
            unsafe {
                let _ = self.data.unchecked_advise_range(memmap2::UncheckedAdvice::DontNeed, b.file_offset as usize, b.comp_size as usize);
            }
        }
        #[cfg(not(unix))]
        let _ = bi;
    }

    /// Decodes a record of an MDX file as text, without the trailing NUL.
    pub fn record_text(&self, bytes: &[u8]) -> String {
        let mut b = bytes;
        if self.encoding == TextEncoding::Utf16Le {
            while b.len() >= 2 && b[b.len() - 2..] == [0, 0] {
                b = &b[..b.len() - 2];
            }
        } else {
            while let [rest @ .., 0] = b {
                b = rest;
            }
        }
        decode_text(self.encoding, b)
    }

    pub fn file_len(&self) -> u64 {
        self.data.len() as u64
    }
}

pub fn decode_text(enc: TextEncoding, b: &[u8]) -> String {
    match enc {
        TextEncoding::Utf8 => String::from_utf8_lossy(b).into_owned(),
        TextEncoding::Utf16Le => {
            let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&u)
        }
        TextEncoding::Gb18030 => encoding_rs::GB18030.decode(b).0.into_owned(),
        TextEncoding::Big5 => encoding_rs::BIG5.decode(b).0.into_owned(),
    }
}
