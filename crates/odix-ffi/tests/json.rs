//! A dictionary whose entries are JSON, through the C API: the same as the fixed examples.

use std::ffi::{c_char, CStr, CString};
use std::path::{Path, PathBuf};

use odix_ffi::capi::*;
use odix_tools::convert::{convert_source, Options, ResourcePlan};
use odix_tools::export::SourceMeta;
use odix_tools::source_text::TextSource;

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take(p: *mut c_char) -> String {
    assert!(!p.is_null(), "{}", unsafe { CStr::from_ptr(odix_last_error()) }.to_str().unwrap());
    let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned();
    odix_free_string(p);
    s
}

fn ids(f: impl FnOnce(*mut *mut u32, *mut usize) -> i32) -> Vec<u32> {
    let mut p = std::ptr::null_mut();
    let mut n = 0usize;
    assert_eq!(f(&mut p, &mut n), 0);
    let v = if n == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(p, n) }.to_vec() };
    odix_free_ids(p, n);
    v
}

fn dictionary(dir: &Path) -> PathBuf {
    let text = Path::new(env!("CARGO_MANIFEST_DIR")).join("../odix-tools/tests/json/words.txt");
    let m = SourceMeta::read(&text.with_extension("meta.json")).unwrap();
    let o = Options {
        json: Some((m.json.clone().unwrap(), odix_tools::views::read_dir(&text.with_extension("views")).unwrap())),
        given_templates: Some(odix_tools::templates::read_dir(&text.with_extension("templates")).unwrap()),
        ..Default::default()
    };
    convert_source(&TextSource::open(&[text], m.to_header()).unwrap(), "words", &ResourcePlan::Sources(vec![]), dir, &o).unwrap().odix_path
}

#[test]
fn json_through_the_c_api() {
    let dir = std::env::temp_dir().join(format!("odix-ffi-json-{}", std::process::id()));
    let file = dictionary(&dir);
    let d = odix_open(c(file.to_str().unwrap()).as_ptr());
    assert!(!d.is_null());
    let all: String = (0..odix_entry_count(d) as u32).map(|id| format!("== {}\n{}\n", take(odix_headword(d, id)), take(odix_entry_html(d, id)))).collect();
    assert_eq!(all, include_str!("../../odix-tools/tests/json/words.html").replace("\r\n", "\n"));

    let run = ids(|p, n| odix_lookup(d, c("operate").as_ptr(), p, n));
    let html = take(odix_entry_html(d, run[0]));
    assert_eq!(take(odix_entries_html(d, run.as_ptr(), 1)), format!("<link rel=\"stylesheet\" href=\"res://words.css\">\n<article id=\"e{}\" title=\"run\">{html}</article>", run[0]));
    assert!(take(odix_page(d, run.as_ptr(), 1, std::ptr::null(), std::ptr::null())).contains(&html));
    assert_eq!(take(odix_entry_hash(d, run[0])), "e6eddb3ebb30082d");

    let words = |v: Vec<u32>| v.into_iter().map(|id| take(odix_headword(d, id))).collect::<Vec<_>>();
    let scan = |re: &str, text: i32| words(ids(|p, n| odix_scan(d, 0, 100, c(re).as_ptr(), 0, 0, 1, text, p, n)));
    assert_eq!(scan("run slowly", 1), ["jog"]);
    assert_eq!(scan("jpg|ol>|class", 1), Vec::<String>::new());
    assert_eq!(scan("jpg", 0), ["run"]);
    assert_eq!(words(ids(|p, n| odix_search(d, c("\"small business\"").as_ptr(), 10, p, n))), ["run"]);
    odix_close(d);
    std::fs::remove_dir_all(&dir).unwrap();
}
