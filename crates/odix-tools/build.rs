//! Compiles the app's shared C++ MDX sort module (libCommon/src/main/cpp) so
//! the converter can check that the MDX key order it reads matches it.
//! Set ODIX_SORT_CPP to its folder if the Android project is elsewhere; if the
//! folder is missing, the sort check is left out.

use std::path::PathBuf;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(sortcheck)");
    println!("cargo:rerun-if-env-changed=ODIX_SORT_CPP");
    println!("cargo:rerun-if-changed=cpp/sortshim.cpp");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dir = std::env::var("ODIX_SORT_CPP").map(PathBuf::from).unwrap_or_else(|_| {
        manifest.join("../../../Android/libCommon/src/main/cpp")
    });
    let files = ["mdx_builder_sort.cpp", "mdx_tolower.cpp", "unicode_fold_sort.cpp", "mdict_utils_sort.cpp"];
    if !files.iter().all(|f| dir.join(f).exists()) {
        println!("cargo:warning=C++ sort module not found at {}; building without the sort check", dir.display());
        return;
    }
    let mut b = cc::Build::new();
    b.cpp(true).include(&dir).file(manifest.join("cpp/sortshim.cpp"));
    for f in files {
        b.file(dir.join(f));
        println!("cargo:rerun-if-changed={}", dir.join(f).display());
    }
    if b.get_compiler().is_like_msvc() {
        b.flag("/std:c++17").flag("/utf-8").flag("/EHsc");
    } else {
        b.flag("-std=c++17");
    }
    b.warnings(false).compile("mdxsort");
    println!("cargo:rustc-cfg=sortcheck");
}
