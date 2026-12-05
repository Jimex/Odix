//! Converting the small MDX dictionaries in `tests/data`: the output is an ODIX file that passes
//! its own checks and the converter's check against the MDX, and the reader refuses anything else.

use std::path::{Path, PathBuf};

use mdx::{Inflater, Mdx};
use odix_core::format::sec;
use odix_core::Odix;
use odix_tools::convert::{self, Options};

fn data() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data")
}

fn names() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(data())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map_or(false, |x| x == "mdx"))
        .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    v.sort();
    assert_eq!(v.len(), 7, "fixtures: {v:?}");
    v
}

/// The `odix-cli convert` defaults, without resources.
fn cli_defaults() -> Options {
    let mut o = Options::default();
    o.settings.block_size = 16 * 1024;
    o.settings.dict_size = 112 * 1024;
    o.settings.level = 19;
    o.settings.fts = true;
    o.resources = false;
    o.verify = true;
    o
}

fn convert_one(name: &str) -> (tempdir::Dir, PathBuf) {
    let dir = tempdir::Dir::new(name);
    let r = convert::convert(&data().join(format!("{name}.mdx")), dir.path(), &cli_defaults()).unwrap();
    assert_eq!(r.odix_path.file_name().unwrap().to_string_lossy(), format!("{name}.odix"));
    let v = r.verify.as_ref().expect("verify ran");
    assert_eq!((v.lookup_failures, v.redirect_failures), (0, 0), "{name}: verify {v:?}");
    let p = r.odix_path.clone();
    (dir, p)
}

#[test]
fn conversions_are_odix() {
    for name in names() {
        let (_dir, p) = convert_one(&name);
        let raw = std::fs::read(&p).unwrap();
        assert!(raw.starts_with(b"ODIX\0\r\n\x1a\n"), "{name}");
        assert_eq!(&raw[9..16], &[0u8; 7], "{name}: reserved header bytes");
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("odix-norm-1") && text.contains("odix-uax29-cjk2-1"), "{name}");
        assert!(!text.contains("ldx-"), "{name}: an ldx- name was written");

        let o = Odix::open(&p).unwrap();
        assert_eq!(o.header.format_name(), "ODIX 1.0");
        o.verify().unwrap();
        assert_eq!(o.header.section_table_offset, 64);
        for s in &o.sections {
            assert_eq!(s.offset % 4096, 0, "{name}: section {}", s.name());
        }
        assert!(o.sections.iter().any(|s| s.kind == sec::BLKS) && o.sections.iter().any(|s| s.kind == sec::FTSI), "{name}");
        let all: Vec<u32> = (0..o.entry_count()).collect();
        assert!(o.page(&all).unwrap().contains("odix:entries"));

        let mdx = Mdx::open(data().join(format!("{name}.mdx")), Inflater::Standard).unwrap();
        let (mut checked, mut found) = (0, 0);
        for k in &mdx.keys {
            let q = k.key.trim_matches('\u{feff}');
            if q.trim().is_empty() {
                continue;
            }
            found += usize::from(!o.lookup(q).unwrap().is_empty());
            checked += 1;
        }
        assert!(checked > 0 && found * 2 >= checked, "{name}: {found} of {checked} MDX keys found");
    }
}

#[test]
fn redirects_become_variant_keys() {
    // Test_Link has @@@LINK= redirects.
    let (_dir, p) = convert_one("Test_Link");
    let o = Odix::open(&p).unwrap();
    let mdx = Mdx::open(data().join("Test_Link.mdx"), Inflater::Standard).unwrap();
    let mut redirects = 0;
    for i in 0..mdx.keys.len() {
        let (a, b) = mdx.record_range(i);
        let mut cache = None;
        let body = mdx.record_text(&mdx.read_range(a, b, &mut cache).unwrap());
        if body.trim_start().starts_with("@@@LINK=") {
            redirects += 1;
            let k = &mdx.keys[i].key;
            let hits = o.lookup(k).unwrap();
            assert!(!hits.is_empty() && hits.iter().all(|h| h.variant), "{k}: {hits:?}");
        }
    }
    assert!(redirects > 0, "Test_Link has no redirects");
}

#[test]
fn damaged_or_foreign_files_are_refused() {
    let (dir, p) = convert_one("TestLeamma");
    let good = std::fs::read(&p).unwrap();
    let try_open = |b: &[u8], file: &str| {
        let p = dir.path().join(file);
        std::fs::write(&p, b).unwrap();
        Odix::open(&p).err().map(|e| e.to_string())
    };
    assert_eq!(try_open(&good, "ok.odix"), None);
    // Other magic, including the LDX magic used while the format was designed.
    let mut b = good.clone();
    b[3] = b'Y';
    assert_eq!(try_open(&b, "magic.odix").as_deref(), Some("not an ODIX file"));
    let mut b = good.clone();
    b[..9].copy_from_slice(b"LDX\0\r\n\x1a\n\0");
    assert_eq!(try_open(&b, "ldx.odix").as_deref(), Some("not an ODIX file"));
    // An MDX file.
    let mdx = std::fs::read(data().join("TestLeamma.mdx")).unwrap();
    assert_eq!(try_open(&mdx, "x.odix").as_deref(), Some("not an ODIX file"));
    // A changed header byte fails the header CRC.
    let mut b = good.clone();
    b[24] ^= 1;
    let msg = try_open(&b, "crc.odix").unwrap();
    assert!(msg.contains("header checksum"), "{msg}");
    // A newer major version is refused, not guessed at.
    let mut b = good.clone();
    b[16] = 2;
    let msg = try_open(&b, "v2.odix").unwrap();
    assert!(msg.contains("checksum") || msg.contains("major version"), "{msg}");
}

/// The resource ZIP of an MDX with an MDD: `<name>.res.zip`, named in META, with an `ODIX-UUID=`
/// comment naming the dictionary. Needs an MDX with an MDD, so it runs only when ODIX_TEST_MDX
/// is set:
///   cargo test -p odix-tools --test convert -- --ignored
#[test]
#[ignore]
fn resource_zip_names_its_dictionary() {
    let mdx = PathBuf::from(std::env::var("ODIX_TEST_MDX").expect("ODIX_TEST_MDX"));
    let stem = mdx.file_stem().unwrap().to_string_lossy().into_owned();
    let dir = tempdir::Dir::new("res");
    let mut o = cli_defaults();
    o.resources = true;
    o.settings.fts = false;
    let r = convert::convert(&mdx, dir.path(), &o).unwrap();
    let d = Odix::open(&r.odix_path).unwrap();
    assert_eq!(d.meta.resources, vec![format!("{stem}.res.zip")]);
    let z = zip::ZipArchive::new(std::fs::File::open(dir.path().join(format!("{stem}.res.zip"))).unwrap()).unwrap();
    let c = String::from_utf8_lossy(z.comment()).into_owned();
    assert!(c.starts_with("ODIX-UUID="), "{c}");
    assert_eq!(odix_core::format::resource_zip_uuid(&c), Some(d.uuid().as_str()));
    assert!(z.len() > 0);
}

mod tempdir {
    use std::path::{Path, PathBuf};

    /// A folder under the system temp folder, deleted on drop.
    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new(tag: &str) -> Dir {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("odix-test-{}-{n}-{}", std::process::id(), tag.len()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
