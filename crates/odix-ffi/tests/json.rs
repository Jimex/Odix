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

fn last_error() -> String {
    unsafe { CStr::from_ptr(odix_last_error()) }.to_str().unwrap().to_owned()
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

    // An entry as it is stored and as search sees it, found again, and shown with a user's edit.
    let jog = ids(|p, n| odix_lookup(d, c("jog").as_ptr(), p, n))[0];
    let source = take(odix_entry_source(d, run[0]));
    assert!(source.starts_with("{\"phonetic\":{\"uk\":"), "{source}");
    assert_eq!(take(odix_entry_text(d, jog)), "verb to run slowly, as in run running for fun");
    let entry_ref = take(odix_entry_ref(d, run[0]));
    assert_eq!(entry_ref, "run\u{1f}e6eddb3ebb30082d\u{1f}0\u{1f}0\u{1e}");
    let find = |r: &str| {
        let mut id = 77;
        (odix_find_entry(d, c(r).as_ptr(), &mut id), id)
    };
    assert_eq!((find(&entry_ref), find(entry_ref.trim_end_matches('\u{1e}'))), ((0, run[0]), (0, run[0])));
    assert_eq!(find("run\u{1f}0000000000000000\u{1f}0\u{1f}5\u{1e}"), (1, run[0]));
    assert_eq!(find("Run\u{1f}e6eddb3ebb30082d\u{1f}0\u{1f}0\u{1e}"), (2, 77));
    assert_eq!((find("run"), find("a\u{1f}b\u{1f}c\u{1f}d\u{1e}"), find("")), ((-1, 77), (-1, 77), (-1, 77)));
    assert!(last_error().contains("not an entry reference"));
    for id in 0..odix_entry_count(d) as u32 {
        let source = take(odix_entry_source(d, id));
        let whole = take(odix_entries_html(d, &id, 1));
        assert_eq!(take(odix_entries_html_with(d, id, std::ptr::null(), c(&source).as_ptr())), whole);
        assert_eq!(find(&take(odix_entry_ref(d, id))), (0, id));
        let laid_out = take(odix_format_json(c(&source).as_ptr(), 2));
        assert_eq!(take(odix_entries_html_with(d, id, std::ptr::null(), c(&laid_out).as_ptr())), whole);
        assert!(odix_check_source(d, c(&take(odix_headword(d, id))).as_ptr(), c(&laid_out).as_ptr()).is_null());
    }
    let with = |word: &str, source: &str| take(odix_entries_html_with(d, jog, c(word).as_ptr(), c(source).as_ptr()));
    assert!(with("a<b", "{\"senses\": []}").contains(&format!("<article id=\"e{jog}\" title=\"a&lt;b\">")));
    let wrong = with("jog", "{\"senses\": 1,}");
    assert!(wrong.contains("words.css") && wrong.contains("data-odix-error=\"line 1, column 14") && wrong.contains("<pre>"), "{wrong}");
    let check = |source: &str| take(odix_check_source(d, c("jog").as_ptr(), c(source).as_ptr()));
    assert!(check("{\n  \"senses\": 1,}").starts_with("line 2, column 15: "), "{}", check("{\n  \"senses\": 1,}"));
    assert!(take(odix_check_source(std::ptr::null(), c("a").as_ptr(), c("{}").as_ptr())).contains("closed dictionary"));
    assert!(odix_format_json(c("{").as_ptr(), 2).is_null() && last_error().contains("line 1, column 2"));
    assert_eq!(take(odix_format_json(c("{\"a\":1.10}").as_ptr(), -3)), "{\n\"a\": 1.10\n}");
    odix_close(d);

    // A merge into it. The edit that was made of the entry before is found again only where nothing changed.
    let patch = dir.join("p.jsonl");
    let change = serde_json::json!({"op": "replace", "headword": "jog", "json": "{ \"senses\": [] }", "base_hash": "0"});
    std::fs::write(&patch, change.to_string()).unwrap();
    let merge = |force: i32| -> serde_json::Value {
        serde_json::from_str(&take(odix_merge(c(file.to_str().unwrap()).as_ptr(), c(patch.to_str().unwrap()).as_ptr(), c("").as_ptr(), 3, 0, force, 0))).unwrap()
    };
    let r = merge(0);
    assert_eq!((r["replaced"].as_u64(), r["conflicts"].as_array().unwrap().len()), (Some(0), 1), "{r}");
    assert_eq!(merge(1)["replaced"], 1);
    let d = odix_open(c(file.to_str().unwrap()).as_ptr());
    let jog = ids(|p, n| odix_lookup(d, c("jog").as_ptr(), p, n))[0];
    let mut id = 0;
    assert_eq!((take(odix_entry_source(d, jog)), odix_find_entry(d, c(&entry_ref).as_ptr(), &mut id)), ("{\"senses\":[]}".to_owned(), 0));
    assert_eq!(take(odix_entry_html(d, id)), html);
    odix_close(d);
    std::fs::remove_dir_all(&dir).unwrap();
}
