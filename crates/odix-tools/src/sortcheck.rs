//! Checks the MDX key order against the app's C++ sort module.

use mdx::{Mdx, TextEncoding};

#[derive(Debug, Default)]
pub struct SortCheck {
    pub available: bool,
    pub mode: &'static str,
    pub pairs: usize,
    pub out_of_order: usize,
    pub examples: Vec<(String, String)>,
}

#[cfg(sortcheck)]
mod ffi {
    extern "C" {
        pub fn odix_sort_key(
            data: *const u8, len: usize, mode: i32, is_utf16: i32, fold: i32, alnum: i32,
            enc: *const std::os::raw::c_char, out: *mut u8, cap: usize, out_len: *mut usize,
        ) -> i32;
        pub fn odix_sort_compare(a: *const u8, la: usize, b: *const u8, lb: usize, mode: i32, is_utf16: i32) -> i32;
    }
}

/// Mirrors MDictBase.kt: MdxBuilder order for files registered by e-mail,
/// mdict-utils order for other UTF-8 files.
pub fn check(m: &Mdx) -> SortCheck {
    #[cfg(not(sortcheck))]
    {
        let _ = m;
        SortCheck::default()
    }
    #[cfg(sortcheck)]
    {
        use std::ffi::CString;
        let utf16 = m.encoding == TextEncoding::Utf16Le;
        let by_email = m.header.get("RegisterBy").map_or(true, |v| v == "EMail");
        let (mode, name) = if by_email || m.encoding != TextEncoding::Utf8 { (1, "MdxBuilder") } else { (3, "MdictUtils") };
        let fold = !m.header_flag("KeyCaseSensitive");
        let alnum = m.header_flag("StripKey");
        let enc = match m.encoding {
            TextEncoding::Utf8 => "utf-8",
            TextEncoding::Utf16Le => "",
            TextEncoding::Gb18030 => "gbk",
            TextEncoding::Big5 => "big5",
        };
        let enc_c = CString::new(enc).unwrap();
        let key_of = |raw: &[u8]| -> Vec<u8> {
            let mut out = vec![0u8; raw.len() * 4 + 16];
            let mut n = 0usize;
            let r = unsafe {
                ffi::odix_sort_key(raw.as_ptr(), raw.len(), mode, utf16 as i32, fold as i32, alnum as i32,
                    enc_c.as_ptr(), out.as_mut_ptr(), out.len(), &mut n)
            };
            if r == -3 {
                out.resize(n, 0);
                unsafe {
                    ffi::odix_sort_key(raw.as_ptr(), raw.len(), mode, utf16 as i32, fold as i32, alnum as i32,
                        enc_c.as_ptr(), out.as_mut_ptr(), out.len(), &mut n)
                };
            }
            out.truncate(n);
            out
        };
        let mut res = SortCheck { available: true, mode: name, ..Default::default() };
        let mut prev: Option<Vec<u8>> = None;
        for (i, k) in m.keys.iter().enumerate() {
            let sk = key_of(&k.raw);
            if let Some(p) = &prev {
                res.pairs += 1;
                let c = unsafe { ffi::odix_sort_compare(p.as_ptr(), p.len(), sk.as_ptr(), sk.len(), mode, utf16 as i32) };
                if c > 0 {
                    res.out_of_order += 1;
                    if res.examples.len() < 10 {
                        res.examples.push((m.keys[i - 1].key.clone(), k.key.clone()));
                    }
                }
            }
            prev = Some(sk);
        }
        res
    }
}
