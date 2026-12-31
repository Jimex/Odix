//! On-disk layout: header, section table, section types and META.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::normalize::NormProfile;

/// Magic of ODIX files. The bytes after the name catch text-mode transfer damage.
pub const MAGIC: [u8; 9] = *b"ODIX\0\r\n\x1a\n";
/// Format version written in new files and the only major version readers accept.
pub const MAJOR: u16 = 1;
pub const MINOR: u16 = 0;
pub const HEADER_LEN: usize = 64;
/// Where the header fields start: after the 9-byte magic and 7 reserved zero bytes.
const FIELDS_AT: usize = 16;
/// Offset of the header CRC field.
pub const CRC_OFFSET: usize = FIELDS_AT + 28;
pub const SECTION_ENTRY_LEN: usize = 32;
pub const ALIGN: u64 = 4096;

pub const FLAG_FTS: u32 = 1;
pub const FLAG_ENCRYPTED: u32 = 2;
pub const FLAG_RESOURCES: u32 = 4;

pub const SECTION_CRITICAL: u32 = 1;

/// Display headwords per front-coded HWRD block.
pub const HWRD_BLOCK: u32 = 32;
pub const BIDX_RECORD: usize = 24;
pub const CODEC_MASK: u16 = 0x000F;
pub const CODEC_STORED: u16 = 0;
pub const CODEC_ZSTD: u16 = 1;
pub const BLOCK_USES_ZDIC: u16 = 0x0010;

/// KEYS values: bits 63–62 say how to read the low 32 bits.
pub const KIND_SINGLE: u64 = 0;
pub const KIND_VARIANT: u64 = 1;
pub const KIND_MULTI: u64 = 2;

pub type SectionType = [u8; 4];

pub mod sec {
    use super::SectionType;
    pub const META: SectionType = *b"META";
    pub const KEYS: SectionType = *b"KEYS";
    pub const MULT: SectionType = *b"MULT";
    pub const HWRD: SectionType = *b"HWRD";
    pub const BIDX: SectionType = *b"BIDX";
    pub const ZDIC: SectionType = *b"ZDIC";
    pub const BLKS: SectionType = *b"BLKS";
    pub const TMPL: SectionType = *b"TMPL";
    pub const FTSI: SectionType = *b"FTSI";
    pub const FTSP: SectionType = *b"FTSP";
    pub const FTSN: SectionType = *b"FTSN";
    pub const RANK: SectionType = *b"RANK";
    pub const TOCS: SectionType = *b"TOCS";
    /// Original spellings of variant keys: u32 FST length, an FST from
    /// `normalized key, 0x00, spelling` to an entry id, or (bit 63 set) to the
    /// offset of a varint count and ids in the list area after the FST.
    /// Optional; without it a variant shows its normalized key.
    pub const VARS: SectionType = *b"VARS";
    /// Places in entries that redirects lead to: u32 FST length, an FST from `normalized key, 0x00,
    /// spelling, 0x00, entry id (u32, big-endian)` to an offset in the area after it, where the
    /// anchor is a varint length and UTF-8. Only for redirects that have one (see `anchors`).
    pub const ANCH: SectionType = *b"ANCH";
    /// The dictionary author's own data: named items the format gives no meaning (see `user`).
    pub const USER: SectionType = *b"USER";
    /// The views that make HTML of entries in JSON (see `views`). Critical: without them there is
    /// nothing to show.
    pub const VIEW: SectionType = *b"VIEW";

    pub const KNOWN: [SectionType; 17] =
        [META, KEYS, MULT, HWRD, BIDX, ZDIC, BLKS, TMPL, FTSI, FTSP, FTSN, RANK, TOCS, VARS, ANCH, USER, VIEW];
}

pub fn align_up(v: u64) -> u64 {
    (v + ALIGN - 1) / ALIGN * ALIGN
}

/// The 64-byte header: magic 0–8, reserved (zero) 9–15, major 16, minor 18, flags 20, entry
/// count 24, key count 28, section table offset 32, section count 40, CRC 44, UUID 48–63.
#[derive(Clone, Debug, Default)]
pub struct Header {
    pub major: u16,
    pub minor: u16,
    pub flags: u32,
    pub entry_count: u32,
    pub key_count: u32,
    pub section_table_offset: u64,
    pub section_count: u32,
    pub crc: u32,
    pub uuid: [u8; 16],
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

impl Header {
    pub fn to_bytes(&self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        b[..MAGIC.len()].copy_from_slice(&MAGIC);
        let f = FIELDS_AT;
        b[f..f + 2].copy_from_slice(&self.major.to_le_bytes());
        b[f + 2..f + 4].copy_from_slice(&self.minor.to_le_bytes());
        b[f + 4..f + 8].copy_from_slice(&self.flags.to_le_bytes());
        b[f + 8..f + 12].copy_from_slice(&self.entry_count.to_le_bytes());
        b[f + 12..f + 16].copy_from_slice(&self.key_count.to_le_bytes());
        b[f + 16..f + 24].copy_from_slice(&self.section_table_offset.to_le_bytes());
        b[f + 24..f + 28].copy_from_slice(&self.section_count.to_le_bytes());
        b[f + 28..f + 32].copy_from_slice(&self.crc.to_le_bytes());
        b[f + 32..f + 48].copy_from_slice(&self.uuid);
        b
    }

    /// Reads an ODIX header; any other magic (or a file shorter than the header) is
    /// [Error::NotOdix].
    pub fn parse(b: &[u8]) -> Result<Header> {
        if b.len() < HEADER_LEN || !b.starts_with(&MAGIC) {
            return Err(Error::NotOdix);
        }
        let f = FIELDS_AT;
        Ok(Header {
            major: u16_at(b, f),
            minor: u16_at(b, f + 2),
            flags: u32_at(b, f + 4),
            entry_count: u32_at(b, f + 8),
            key_count: u32_at(b, f + 12),
            section_table_offset: u64_at(b, f + 16),
            section_count: u32_at(b, f + 24),
            crc: u32_at(b, f + 28),
            uuid: b[f + 32..f + 48].try_into().unwrap(),
        })
    }

    /// "ODIX 1.0".
    pub fn format_name(&self) -> String {
        format!("ODIX {}.{}", self.major, self.minor)
    }
}

/// CRC32C over the 64 header bytes with the CRC field zeroed, then the section table.
pub fn header_crc(header: &[u8], table: &[u8]) -> u32 {
    let mut h = [0u8; HEADER_LEN];
    h.copy_from_slice(&header[..HEADER_LEN]);
    h[CRC_OFFSET..CRC_OFFSET + 4].fill(0);
    let c = crc32c::crc32c(&h);
    crc32c::crc32c_append(c, table)
}

#[derive(Clone, Debug)]
pub struct SectionEntry {
    pub kind: SectionType,
    pub flags: u32,
    pub offset: u64,
    pub length: u64,
    pub checksum: u64,
}

impl SectionEntry {
    pub fn to_bytes(&self) -> [u8; SECTION_ENTRY_LEN] {
        let mut b = [0u8; SECTION_ENTRY_LEN];
        b[0..4].copy_from_slice(&self.kind);
        b[4..8].copy_from_slice(&self.flags.to_le_bytes());
        b[8..16].copy_from_slice(&self.offset.to_le_bytes());
        b[16..24].copy_from_slice(&self.length.to_le_bytes());
        b[24..32].copy_from_slice(&self.checksum.to_le_bytes());
        b
    }

    pub fn parse(b: &[u8]) -> SectionEntry {
        SectionEntry {
            kind: b[0..4].try_into().unwrap(),
            flags: u32_at(b, 4),
            offset: u64_at(b, 8),
            length: u64_at(b, 16),
            checksum: u64_at(b, 24),
        }
    }

    pub fn name(&self) -> String {
        String::from_utf8_lossy(&self.kind).into_owned()
    }
}

pub fn uuid_string(u: &[u8; 16]) -> String {
    let h: String = u.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ContentType {
    #[serde(rename = "html")]
    Html,
    #[serde(rename = "html-compact")]
    HtmlCompact,
    #[serde(rename = "markdown")]
    Markdown,
    #[serde(rename = "text")]
    Text,
    /// Made into HTML by the dictionary's views (`VIEW`) when it is shown.
    #[serde(rename = "json")]
    Json,
}

/// What programs need to know about entries in JSON: the rules they follow, and JSON Pointers to the
/// fields that mean something (see `odix_view::fields`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct JsonMeta {
    #[serde(default = "json_rules")]
    pub rules: String,
    #[serde(default = "view_rules")]
    pub views: String,
    /// Left out of search.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub no_search: Vec<String>,
    /// Strings that hold HTML.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markup: Vec<String>,
    /// Strings that name an entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<String>,
}

fn json_rules() -> String {
    odix_view::JSON_RULES.into()
}

fn view_rules() -> String {
    odix_view::VIEW_RULES.into()
}

impl Default for JsonMeta {
    fn default() -> JsonMeta {
        JsonMeta { rules: json_rules(), views: view_rules(), no_search: Vec::new(), markup: Vec::new(), words: Vec::new() }
    }
}

impl JsonMeta {
    pub fn is_supported(&self) -> bool {
        self.rules == odix_view::JSON_RULES && self.views == odix_view::VIEW_RULES
    }

    pub fn fields(&self) -> odix_view::Result<odix_view::Fields> {
        odix_view::Fields::new(&self.no_search, &self.markup, &self.words)
    }
}

pub const TOKENIZER_PROFILE: &str = "odix-uax29-cjk2-1";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TokenizerProfile {
    pub name: String,
}

impl TokenizerProfile {
    pub fn standard() -> Self {
        TokenizerProfile { name: TOKENIZER_PROFILE.into() }
    }
    pub fn is_supported(&self) -> bool {
        self.name == TOKENIZER_PROFILE
    }
}

/// Archive comment of a resource ZIP, pairing it with the dictionary file whose UUID it names.
pub fn resource_zip_comment(uuid: &str) -> String {
    format!("ODIX-UUID={uuid}")
}

/// The UUID a resource ZIP's comment (`ODIX-UUID=…`) names; None for any other comment.
pub fn resource_zip_uuid(comment: &str) -> Option<&str> {
    comment.trim().strip_prefix("ODIX-UUID=").map(str::trim)
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct FtsStats {
    /// Entries indexed (all entries, pages included).
    pub doc_count: u32,
    /// Mean entry length in tokens, for BM25.
    pub avg_len: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Meta {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub licence: Option<String>,
    pub content: ContentType,
    /// Compact HTML style table: marker number to [opening, closing].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub compact_styles: BTreeMap<String, [String; 2]>,
    /// For entries in JSON, which must have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<JsonMeta>,
    pub normalization: NormProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer: Option<TokenizerProfile>,
    #[serde(default)]
    pub resources: Vec<String>,
    #[serde(default)]
    pub page_count: u32,
    /// When the dictionary was first built (ISO 8601, UTC).
    #[serde(default)]
    pub created: String,
    /// When its entries were last changed by a merge (ISO 8601, UTC); empty when never.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub modified: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fts: Option<FtsStats>,
    /// Free-form information about where the file came from (converter, source header).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<serde_json::Value>,
    /// The dictionary author's own properties. Readers may ignore them; tools that rebuild the
    /// file (merge, export and build) keep them as they are.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub custom: serde_json::Map<String, serde_json::Value>,
}
