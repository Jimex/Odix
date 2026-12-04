//! The ODIX header layout, its checksum, and the identifiers stored in files.

use odix_core::format::*;
use odix_core::{Error, NormProfile};

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn sample() -> Header {
    Header {
        major: MAJOR,
        minor: MINOR,
        flags: FLAG_FTS | FLAG_RESOURCES,
        entry_count: 123_456,
        key_count: 234_567,
        section_table_offset: HEADER_LEN as u64,
        section_count: 11,
        crc: 0xDEAD_BEEF,
        uuid: *b"0123456789abcdef",
    }
}

#[test]
fn header_layout() {
    let b = sample().to_bytes();
    assert_eq!(b.len(), 64);
    assert_eq!(&b[0..9], b"ODIX\0\r\n\x1a\n");
    assert_eq!(&b[9..16], &[0u8; 7]);
    assert_eq!(u16_at(&b, 16), MAJOR);
    assert_eq!(u16_at(&b, 18), MINOR);
    assert_eq!(u32_at(&b, 20), FLAG_FTS | FLAG_RESOURCES);
    assert_eq!(u32_at(&b, 24), 123_456);
    assert_eq!(u32_at(&b, 28), 234_567);
    assert_eq!(u64_at(&b, 32), 64);
    assert_eq!(u32_at(&b, 40), 11);
    assert_eq!(u32_at(&b, 44), 0xDEAD_BEEF);
    assert_eq!(&b[48..64], b"0123456789abcdef");
    assert_eq!(CRC_OFFSET, 44);
}

#[test]
fn header_round_trips() {
    let h = Header::parse(&sample().to_bytes()).unwrap();
    assert_eq!(h.to_bytes(), sample().to_bytes());
    assert_eq!(h.format_name(), "ODIX 1.0");
}

#[test]
fn other_magic_and_short_input_are_refused() {
    let good = sample().to_bytes();
    for m in [
        &b"LDX\0\r\n\x1a\n\0"[..],
        &b"ODIX\0\n\x1a\n\0"[..],
        &b"odix\0\r\n\x1a\n"[..],
        &b"ODIX\r\n\x1a\n\0"[..],
    ] {
        let mut b = good;
        b[..9].copy_from_slice(m);
        assert!(matches!(Header::parse(&b), Err(Error::NotOdix)), "{m:?}");
    }
    assert!(matches!(Header::parse(&good[..63]), Err(Error::NotOdix)));
    assert!(matches!(Header::parse(b""), Err(Error::NotOdix)));
}

#[test]
fn header_crc_skips_its_own_field() {
    let table = [7u8; 64];
    let mut a = sample();
    let mut b = sample();
    a.crc = 1;
    b.crc = 2;
    let c = header_crc(&a.to_bytes(), &table);
    assert_eq!(c, header_crc(&b.to_bytes(), &table));
    // Every other header byte and the section table are covered.
    let mut h = a.to_bytes();
    h[24] ^= 1;
    assert_ne!(c, header_crc(&h, &table));
    let mut t = table;
    t[0] ^= 1;
    assert_ne!(c, header_crc(&a.to_bytes(), &t));
}

#[test]
fn stored_identifiers() {
    assert_eq!(NormProfile::default().name, "odix-norm-1");
    assert!(NormProfile::default().is_supported());
    let mut n = NormProfile::default();
    n.name = "ldx-norm-1".into();
    assert!(!n.is_supported());
    assert_eq!(TokenizerProfile::standard().name, "odix-uax29-cjk2-1");
    assert!(!TokenizerProfile { name: "ldx-uax29-cjk2-1".into() }.is_supported());
    assert_eq!(resource_zip_comment("abc"), "ODIX-UUID=abc");
    assert_eq!(resource_zip_uuid(" ODIX-UUID=abc \n"), Some("abc"));
    assert_eq!(resource_zip_uuid("LDX-UUID=abc"), None);
    assert_eq!(resource_zip_uuid("something else"), None);
}
