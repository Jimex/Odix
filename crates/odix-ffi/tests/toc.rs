//! Contents trees through the C API, and the converter of the apps, which takes over contents files.

use std::collections::BTreeMap;
use std::ffi::{c_char, CStr, CString};
use std::path::{Path, PathBuf};

use odix_ffi::capi::*;
use odix_ffi::Dict;
use odix_tools::convert::{convert_source, Options, ResourcePlan};
use odix_tools::source_text::TextSource;
use odix_tools::toc::Toc;

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn last_error() -> String {
    unsafe { CStr::from_ptr(odix_last_error()) }.to_str().unwrap().to_owned()
}

fn take(p: *mut c_char) -> String {
    assert!(!p.is_null(), "{}", last_error());
    let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned();
    odix_free_string(p);
    s
}

fn rows(p: *mut c_char) -> Vec<Vec<String>> {
    let s = take(p);
    assert!(s.is_empty() || s.ends_with('\u{1e}'));
    s.split_terminator('\u{1e}').map(|r| r.split('\u{1f}').map(String::from).collect()).collect()
}

fn nodes_of(d: *const Dict, id: u32) -> Vec<u32> {
    let (mut p, mut n) = (std::ptr::null_mut(), 0usize);
    assert_eq!(odix_toc_nodes_of_entry(d, id, &mut p, &mut n), 0, "{}", last_error());
    let v = if n == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(p, n) }.to_vec() };
    odix_free_ids(p, n);
    v
}

fn of_slug(d: *const Dict, link: &str) -> Option<u32> {
    let mut node = u32::MAX;
    match odix_toc_node_of_slug(d, c(link).as_ptr(), &mut node) {
        0 => Some(node),
        1 => None,
        _ => panic!("{}", last_error()),
    }
}

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("odix-ffi-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn built(dir: &Path, toc: Option<&str>) -> PathBuf {
    let txt = dir.join("x.txt");
    std::fs::write(&txt, "bank\n<p id=\"r\">river</p>\n</>\nbank\nmoney\n</>\ncat\npet\n</>\nshore\n@@@LINK=bank#r\n</>\n").unwrap();
    let o = Options { toc: toc.map(|t| Toc::parse(t).unwrap()), ..Default::default() };
    convert_source(&TextSource::open(&[txt], BTreeMap::new()).unwrap(), "x", &ResourcePlan::Sources(vec![]), dir, &o).unwrap().odix_path
}

#[test]
fn trees_through_the_c_api() {
    let dir = Dir::new("toc");
    let json = r#"{"trees":[
        {"title":"Words","children":[
            {"title":"Water","slug":"water","expanded":true,"children":[{"entry":"shore"},{"title":"Money","entry":"bank","index":1,"slug":"m-1"}]},
            {"entry":"cat","children":[{"title":"lost","entry":"cow"}]}]},
        {"children":[{"title":"again","entry":"bank"}]}]}"#;
    let d = odix_open(c(built(&dir.0, Some(json)).to_str().unwrap()).as_ptr());
    assert!(!d.is_null(), "{}", last_error());
    let id = |word: &str, nth: usize| {
        let (mut p, mut n) = (std::ptr::null_mut(), 0usize);
        assert_eq!(odix_lookup(d, c(word).as_ptr(), &mut p, &mut n), 0);
        let id = unsafe { *p.add(nth) };
        odix_free_ids(p, n);
        id.to_string()
    };
    let (river, money, cat) = (id("bank", 0), id("bank", 1), id("cat", 0));

    let trees = rows(odix_toc_trees(d));
    assert_eq!(trees, [["0", "Words"], ["6", ""]]);
    let top = rows(odix_toc_children(d, 0));
    assert_eq!(top, [["1", "", "Water", "", "3"], ["4", &cat, "cat", "", "1"]]);
    let water = rows(odix_toc_children(d, 1));
    assert_eq!(water, [["2", &river, "bank", "r", "0"], ["3", &money, "Money", "", "0"]]);
    assert_eq!(rows(odix_toc_children(d, 4)), [["5", "", "lost", "", "0"]]);
    assert!(rows(odix_toc_children(d, 2)).is_empty());
    assert_eq!(rows(odix_toc_children(d, 6)), [["7", &river, "again", "", "0"]]);

    let path = rows(odix_toc_path(d, 3));
    assert_eq!(path, [vec!["0", "", "Words", "", "1"], vec!["1", "", "Water", "", "3"], vec!["3", &money, "Money", "", "0"]]);
    assert_eq!(nodes_of(d, river.parse().unwrap()), [2, 7]);
    assert_eq!(nodes_of(d, cat.parse().unwrap()), [4]);
    assert!(nodes_of(d, 99).is_empty());
    assert_eq!(["toc://water", "water", "TOC://m-1/", "m-1"].map(|s| of_slug(d, s)), [Some(1), Some(1), Some(3), Some(3)]);
    assert_eq!(["toc://", "", "Water", "toc://gone", "é://"].map(|s| of_slug(d, s)), [None; 5]);

    assert!(odix_toc_children(d, 8).is_null() && last_error().contains("no node 8"), "{}", last_error());
    assert!(odix_toc_path(d, u32::MAX).is_null());
    assert_eq!(odix_toc_node_of_slug(d, c("m-1").as_ptr(), std::ptr::null_mut()), -1);
    odix_close(d);

    // Without trees nothing is found, and there is no node to ask for.
    let d = odix_open(c(built(&dir.0, None).to_str().unwrap()).as_ptr());
    assert_eq!(take(odix_toc_trees(d)), "");
    assert!(nodes_of(d, 0).is_empty() && of_slug(d, "toc://water").is_none());
    assert!(odix_toc_children(d, 0).is_null() && last_error().contains("no contents trees"), "{}", last_error());
    odix_close(d);
    assert!(odix_toc_trees(std::ptr::null()).is_null());
}

/// The apps' converter makes trees of the contents file they show, and never fails because of one.
#[test]
fn the_converter_takes_contents_files() {
    let dir = Dir::new("toc-mdx");
    let mdx = dir.0.join("w.mdx");
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../odix-tools/tests/data/Test_Link.mdx"), &mdx).unwrap();
    let convert = || -> (serde_json::Value, Vec<Vec<String>>) {
        let p = odix_convert(c(mdx.to_str().unwrap()).as_ptr(), c(dir.0.join("o").to_str().unwrap()).as_ptr(), c("").as_ptr(), -1, 3, 0, 0);
        let report: serde_json::Value = serde_json::from_str(&take(p)).unwrap();
        let d = odix_open(c(report["odix_path"].as_str().unwrap()).as_ptr());
        let trees = rows(odix_toc_trees(d));
        odix_close(d);
        (report["toc"].clone(), trees)
    };
    std::fs::create_dir_all(dir.0.join("o")).unwrap();
    assert_eq!(convert(), (serde_json::Value::Null, vec![]));
    std::fs::write(dir.0.join("w.toc.json"), r#"{"title":"T","children":[{"title":"x","entry":"TEST1"}]}"#).unwrap();
    let (report, trees) = convert();
    assert_eq!((report["trees"].as_u64(), report["nodes"].as_u64(), trees), (Some(1), Some(1), vec![vec!["0".into(), "T".into()]]));
    std::fs::write(dir.0.join("w.toc.json"), "{").unwrap();
    let (report, trees) = convert();
    assert!(report["unreadable"].is_string() && trees.is_empty(), "{report}");
}
