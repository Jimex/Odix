//! The C API against the Android sample's demo dictionary.

use std::ffi::{c_char, CStr, CString};

use odix_ffi::capi::*;

const DEMO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/android/app/src/main/assets/demo.odix");

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

/// Takes a returned string, freeing it.
fn take(p: *mut c_char) -> String {
    assert!(!p.is_null(), "{}", last_error());
    let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned();
    odix_free_string(p);
    s
}

fn last_error() -> String {
    unsafe { CStr::from_ptr(odix_last_error()) }.to_str().unwrap().to_owned()
}

/// Takes a returned id array, freeing it.
fn ids(f: impl FnOnce(*mut *mut u32, *mut usize) -> i32) -> Vec<u32> {
    let mut p = std::ptr::null_mut();
    let mut n = 0usize;
    assert_eq!(f(&mut p, &mut n), 0, "{}", last_error());
    let v = if n == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(p, n) }.to_vec() };
    odix_free_ids(p, n);
    v
}

#[test]
fn reads_the_demo_dictionary() {
    let d = odix_open(c(DEMO).as_ptr());
    assert!(!d.is_null(), "{}", last_error());
    assert_eq!(odix_entry_count(d), 16);

    let meta = take(odix_meta_json(d));
    assert!(meta.contains("\"title\":\"Fruit Demo\""), "{meta}");
    assert!(meta.contains("\"format\":\"ODIX 1.0\""), "{meta}");

    // A redirect, typed in capitals.
    let found = ids(|p, n| odix_lookup(d, c("PEARS").as_ptr(), p, n));
    assert_eq!(found.len(), 1);
    assert_eq!(take(odix_headword(d, found[0])), "pear");

    let rows = take(odix_match_keyword(d, c("pl").as_ptr(), 10, 0));
    let names: Vec<&str> = rows.split('\u{1e}').filter(|r| !r.is_empty()).map(|r| r.split('\u{1f}').next().unwrap()).collect();
    assert_eq!(names, ["plantain", "plum", "plums"]);

    let both = [d as *const _, d as *const _];
    let rows = take(odix_group_match_keyword(both.as_ptr(), 2, c("pear").as_ptr(), 10, 1));
    assert!(rows.starts_with("0\u{1f}pear\u{1f}") && rows.contains("\u{1e}1\u{1f}pear\u{1f}"), "{rows:?}");

    let html = take(odix_entries_html(d, found.as_ptr(), found.len()));
    assert!(html.contains("res://demo.css") && html.contains("res://img/pear.svg"), "{html}");
    assert!(take(odix_entry_html(d, found[0])).contains("narrow near the stalk"));

    let heads = take(odix_headwords(d, 0, 3));
    assert_eq!(heads.split('\u{1e}').count(), 4);

    let sour: Vec<String> = ids(|p, n| odix_search(d, c("sour").as_ptr(), 10, p, n)).into_iter().map(|id| take(odix_headword(d, id))).collect();
    assert_eq!(sour.len(), 2);
    assert!(sour.contains(&"lemon".to_owned()) && sour.contains(&"lime".to_owned()));

    let scanned = ids(|p, n| odix_scan(d, 0, 16, c("STONE").as_ptr(), 1, 0, 1, 1, p, n));
    assert_eq!(scanned.len(), 3, "cherry, mango and plum mention a stone");
    let variants = ids(|p, n| odix_scan_variants(d, c("^plums$").as_ptr(), 0, p, n));
    assert_eq!(variants.len(), 1);

    assert_eq!(take(odix_normalize(d, c("Crème  Brûlée").as_ptr())), "crème brûlée");
    assert_eq!(take(odix_entry_hash(d, found[0])).len(), 16);
    odix_prefetch(d);
    odix_close(d);
}

#[test]
fn reports_errors() {
    assert!(odix_open(c("no-such-file.odix").as_ptr()).is_null());
    assert!(last_error().starts_with("ODIX: "), "{}", last_error());
    assert!(odix_open(std::ptr::null()).is_null());
    assert!(last_error().contains("path is null"));
    assert_eq!(odix_entry_count(std::ptr::null()), -1);
    assert!(last_error().contains("closed dictionary"));

    assert!(odix_check_pattern(c("a+").as_ptr()).is_null());
    assert!(!take(odix_check_pattern(c("(").as_ptr())).is_empty());
    assert!(!unsafe { CStr::from_ptr(odix_version()) }.to_str().unwrap().is_empty());
}
