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

    // The calls for edits know every content type; any text can be an entry in HTML.
    let mut id = 0;
    assert_eq!(odix_find_entry(d, c(&take(odix_entry_ref(d, found[0]))).as_ptr(), &mut id), 0);
    let source = take(odix_entry_source(d, id));
    assert_eq!((id, &source), (found[0], &take(odix_entry_html(d, id))));
    assert_eq!(take(odix_entries_html_with(d, id, std::ptr::null(), c(&source).as_ptr())), html);
    assert!(take(odix_entry_text(d, id)).contains("narrow near the stalk"));
    assert!(odix_check_source(d, c("pear").as_ptr(), c("<b").as_ptr()).is_null());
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

/// FNV-1a, to pin output that is too long to write out.
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// The output of the calls from before `odix_page`. Applications store hashes of it with the user's
/// edits, so it must stay the same to the byte.
#[test]
fn older_page_calls_are_unchanged() {
    let d = odix_open(c(DEMO).as_ptr());
    let grape = "<div class=\"entry\"><h2>grape</h2><span class=\"pos\">noun</span><p>A small green or purple fruit that grows in bunches on a vine. \
                 Grapes are eaten fresh, dried or made into juice.</p><p class=\"see\">See also: <a href=\"entry://raisin\">raisin</a>, <a href=\"entry://vine\">vine</a></p></div>";
    assert_eq!(take(odix_entries_html(d, [5].as_ptr(), 1)), format!("<link rel=\"stylesheet\" href=\"res://demo.css\">\n{grape}"));
    assert_eq!(take(odix_entry_hash(d, 5)), "07da7eeba4a2b047");
    let all: Vec<u32> = (0..16).collect();
    assert_eq!(fnv(&take(odix_entries_html(d, all.as_ptr(), 16))), 0x3afbfc8cb7787194);
    let each: Vec<String> = all.iter().map(|&i| take(odix_entry_html(d, i))).collect();
    assert_eq!(fnv(&each.join("\u{1e}")), 0x106a4ae35fc3aaa8);
    odix_close(d);
}

#[test]
fn pages_with_host_additions() {
    let d = odix_open(c(DEMO).as_ptr());
    let null = std::ptr::null();
    let ids = [5u32, 0];
    let host = c(r#"{"body_attrs":{"class":"dark"},"links":{"resource":"/res/","entry":"/word/"},
                     "extensions":[{"head_base":"<base-css>","head_override":"<dark-css>","entry_end":"<i>{{headword}}</i>","body_end":"<script src=\"res://app.js\"></script>"}]}"#);
    let fragment = take(odix_entries_fragment(d, ids.as_ptr(), 2, host.as_ptr()));
    assert!(fragment.contains("href=\"/word/raisin\"") && fragment.contains("<i>grape</i>") && !fragment.contains("demo.css"), "{fragment}");
    assert_eq!(take(odix_page_part(d, c("page_head").as_ptr(), host.as_ptr())), "<link rel=\"stylesheet\" href=\"/res/demo.css\">");
    assert_eq!(take(odix_page_part(d, c("body_header").as_ptr(), null)), "");

    let page = take(odix_page(d, ids.as_ptr(), 2, null, host.as_ptr()));
    assert!(page.contains("<base-css><link rel=\"stylesheet\" href=\"/res/demo.css\"><dark-css></head><body class=\"dark\">"), "{page}");
    assert!(page.contains(&fragment) && page.contains("<script src=\"res://app.js\"></script><script>"), "{page}");

    // The application's version of the fragment goes in as it is; its own fragment gives the same page.
    let mine = c("<p>edited res://a.png entry://b {{headword}}</p>");
    let edited = take(odix_page(d, ids.as_ptr(), 2, mine.as_ptr(), host.as_ptr()));
    assert_eq!(edited, page.replace(&fragment, mine.to_str().unwrap()));
    assert_eq!(take(odix_page(d, ids.as_ptr(), 2, c(&fragment).as_ptr(), host.as_ptr())), page);
    let empty = take(odix_page(d, null as *const u32, 0, c("").as_ptr(), null));
    assert!(empty.contains("<body>\n\n\n") && empty.contains("ids:[]"), "\"\" is no entries, not the file's: {empty}");

    // The event is one definition: the page has the script that the pieces give.
    let script = take(odix_entries_event(ids.as_ptr(), 2, 1));
    let js = take(odix_entries_event(ids.as_ptr(), 2, 0));
    assert_eq!(js, "document.dispatchEvent(new CustomEvent(\"odix:entries\",{detail:{ids:[5,0]}}));");
    assert!(page.contains(&script) && script.contains(&js), "{script}");

    assert!(odix_page(d, ids.as_ptr(), 2, null, c(r#"{"extension":[]}"#).as_ptr()).is_null());
    assert!(last_error().contains("host page: unknown field `extension`"), "{}", last_error());
    assert!(odix_page_part(d, c("entry_header").as_ptr(), null).is_null());
    assert!(last_error().contains("no page part \"entry_header\""), "{}", last_error());
    assert!(odix_entries_fragment(d, [99].as_ptr(), 1, null).is_null());
    odix_close(d);
}

#[test]
fn resource_paths() {
    assert_eq!(take(odix_resource_path(c("res://img/My%20Pet.png?v=2").as_ptr())), "img/My Pet.png");
    assert!(odix_resource_path(c("res://../x").as_ptr()).is_null());
    assert!(last_error().contains("not a resource link"));

    let names = c("img/A.png\u{1e}img/a.png\u{1e}b.css");
    let find = |p: &str| {
        let mut found = std::ptr::null_mut();
        let r = odix_find_resource_ignoring_case(c(p).as_ptr(), names.as_ptr(), &mut found);
        (r, if r == 0 { take(found) } else { String::new() })
    };
    assert_eq!(find("B.CSS"), (0, "b.css".into()));
    assert_eq!(find("img/a.png"), (0, "img/a.png".into()));
    assert_eq!(find("c.css"), (1, String::new()));
    assert_eq!(find("IMG/A.PNG").0, -1);
    assert!(last_error().contains("ambiguous") && last_error().contains("img/A.png, img/a.png"), "{}", last_error());
}

#[test]
fn lists_redirects_matching_a_pattern() {
    use odix_tools::convert::{convert_source, Options, ResourcePlan};
    let dir = std::env::temp_dir().join(format!("odix-ffi-variants-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let txt = dir.join("x.txt");
    std::fs::write(&txt, "run\n<p>1</p>\n</>\nwalk\n<p>2</p>\n</>\nRan\n@@@LINK=run\n</>\noutran\n@@@LINK=run\n</>\nwalked\n@@@LINK=walk\n</>\n\
        zb c\n@@@LINK=walk\n</>\nZB\n@@@LINK=run\n</>\nZb\n@@@LINK=walk\n</>\nzb\n@@@LINK=run\n</>\nZB C\n@@@LINK=run\n</>\n").unwrap();
    let src = odix_tools::source_text::TextSource::open(&[txt], Default::default()).unwrap();
    let r = convert_source(&src, "x", &ResourcePlan::Keep(vec![]), &dir, &Options::default()).unwrap();
    let d = odix_open(c(r.odix_path.to_str().unwrap()).as_ptr());
    assert!(!d.is_null(), "{}", last_error());
    let find = |pattern: &str, ignore_case, limit| take(odix_match_variants(d, c(pattern).as_ptr(), ignore_case, limit)).replace('\u{1f}', "=").replace('\u{1e}', " ");
    // Spelled as in the source, in key order, without the headwords.
    assert_eq!(find("^[^zZ]", 0, 100), "outran=0 Ran=0 walked=1 ");
    // Keys with several spellings and entries, one of them the start of the other.
    assert_eq!(find("^z", 1, 100), "ZB=0 zb=0 Zb=1 ZB C=0 zb c=1 ");
    assert_eq!(find("^z", 1, 4), "ZB=0 zb=0 Zb=1 ZB C=0 ");
    assert_eq!(find("ran$", 1, 100), "outran=0 Ran=0 ");
    assert_eq!(find("ran$", 0, 100), "outran=0 ");
    assert_eq!(find("^r.n$", 1, 100), "Ran=0 ");
    assert_eq!(find("^walk$", 0, 100), "");
    assert_eq!(find("", 0, 2), "outran=0 Ran=0 ");
    assert_eq!(find("", 0, 0), "");
    assert_eq!(find("", 0, -1), "");
    assert!(odix_match_variants(d, c("(").as_ptr(), 0, 100).is_null());
    assert!(last_error().contains("regex"), "{}", last_error());
    odix_close(d);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn gives_the_place_a_redirect_leads_to() {
    use odix_tools::convert::{convert_source, Options, ResourcePlan};
    let dir = std::env::temp_dir().join(format!("odix-ffi-anchor-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let txt = dir.join("x.txt");
    std::fs::write(&txt, "test\n<p id=\"one\">1</p>\n</>\nfirst\n@@@LINK=test#one\n</>\n").unwrap();
    let src = odix_tools::source_text::TextSource::open(&[txt], Default::default()).unwrap();
    let r = convert_source(&src, "x", &ResourcePlan::Keep(vec![]), &dir, &Options::default()).unwrap();
    let d = odix_open(c(r.odix_path.to_str().unwrap()).as_ptr());
    assert!(!d.is_null(), "{}", last_error());
    for (word, want) in [("First", "one"), ("test", ""), ("nothing", "")] {
        assert_eq!(take(odix_anchor(d, c(word).as_ptr(), 0)), want, "{word}");
    }
    odix_close(d);
    std::fs::remove_dir_all(&dir).unwrap();
}
