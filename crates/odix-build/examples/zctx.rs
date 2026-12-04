//! Memory of zstd compression contexts with a 112 KB dictionary and 16 KB blocks.
//! cargo run --release -p odix-build --example zctx -- <any file of 1 MB or more>
use zstd_safe::{CCtx, CDict};

fn main() {
    let data = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let dict = &data[100_000..100_000 + 112 * 1024];
    let src = &data[400_000..400_000 + 16 * 1024];
    let mut dst = vec![0u8; 64 * 1024];
    for level in [3, 9, 19] {
        // As now: CDict for an unknown source size.
        let cd = CDict::create(dict, level);
        let mut cc = CCtx::create();
        cc.ref_cdict(&cd).unwrap();
        let n = cc.compress2(&mut dst[..], src).unwrap();
        println!("level {level:2} plain CDict:  cdict {:>6} KB, cctx {:>6} KB, out {n}", cd.sizeof() >> 10, cc.sizeof() >> 10);
        // CDict sized for 16 KB sources.
        unsafe {
            let p = zstd_sys::ZSTD_getCParams(level, 16 * 1024, dict.len());
            let cd = zstd_sys::ZSTD_createCDict_advanced(
                dict.as_ptr().cast(), dict.len(),
                zstd_sys::ZSTD_dictLoadMethod_e::ZSTD_dlm_byCopy,
                zstd_sys::ZSTD_dictContentType_e::ZSTD_dct_auto,
                p, zstd_sys::ZSTD_customMem { customAlloc: None, customFree: None, opaque: std::ptr::null_mut() });
            let cc = zstd_sys::ZSTD_createCCtx();
            zstd_sys::ZSTD_CCtx_refCDict(cc, cd);
            let n = zstd_sys::ZSTD_compress2(cc, dst.as_mut_ptr().cast(), dst.len(), src.as_ptr().cast(), src.len());
            println!("level {level:2} sized CDict:  cdict {:>6} KB, cctx {:>6} KB, out {n}  (wlog {} clog {} hlog {})",
                zstd_sys::ZSTD_sizeof_CDict(cd) >> 10, zstd_sys::ZSTD_sizeof_CCtx(cc) >> 10, p.windowLog, p.chainLog, p.hashLog);
            zstd_sys::ZSTD_freeCCtx(cc);
            zstd_sys::ZSTD_freeCDict(cd);
        }
    }
}
