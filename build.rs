//! Compiles libaom, the AV1 encoder, into this crate: the C files listed in `c/aom/sources.txt`
//! from the `third_party/aom` submodule, with the configuration headers in `c/aom/config` (both
//! made by `scripts/aom-config.sh`), plus `c/encode.c`, and the small C library in `c/libc`
//! that they are built against on every target.
//!
//! The compiler is clang, whatever the target: the build replaces the platform's C headers with
//! `c/libc/include` (`-nostdlibinc`), and for wasm32 it needs a WebAssembly backend. Set `CC` to
//! use a particular clang; for wasm32, `llvm-ar` is looked for next to it.

use std::env;
use std::path::Path;

fn main() {
    let aom = Path::new("third_party/aom");
    if !aom.join("aom/aom_encoder.h").exists() {
        panic!("third_party/aom is empty: run `git submodule update --init`");
    }
    let sources = std::fs::read_to_string("c/aom/sources.txt").expect("c/aom/sources.txt");
    let wasm = env::var("CARGO_CFG_TARGET_ARCH")
        .unwrap()
        .starts_with("wasm");
    let target = env::var("TARGET").unwrap();
    let cc_set = [
        "CC".to_owned(),
        "TARGET_CC".to_owned(),
        format!("CC_{target}"),
        format!("CC_{}", target.replace('-', "_")),
    ]
    .iter()
    .any(|name| env::var_os(name).is_some());

    let configure = |build: &mut cc::Build| {
        if !cc_set {
            build.compiler("clang");
        }
        build
            .flag("-nostdlibinc")
            .include("c/libc/include")
            .define("NDEBUG", None)
            .flag("-std=c11")
            // No fused multiply-add: the same arithmetic on every target.
            .flag("-ffp-contract=off")
            // libaom is most of the module; -Os costs about 10% in speed against -O3 and saves
            // more than half of its size. The same level everywhere, so that native builds and
            // the wasm make the same bytes.
            .opt_level_str("s")
            .warnings(false)
            .flag("-w");
        if wasm {
            build.flag("-msimd128");
        }
    };

    let mut libaom = cc::Build::new();
    configure(&mut libaom);
    libaom
        .include("c/aom")
        .include(aom)
        .files(
            sources
                .lines()
                .filter(|line| !line.is_empty())
                .map(|line| aom.join(line)),
        )
        .file("c/aom/config/aom_config.c")
        .file("c/encode.c")
        .compile("aom");

    let mut libc = cc::Build::new();
    configure(&mut libc);
    // Keeps the compiler from turning the loops in libc.c into calls to the functions they define.
    libc.flag("-fno-builtin")
        .file("c/libc/libc.c")
        .compile("aomlibc");

    println!("cargo:rerun-if-changed=c");
    println!("cargo:rerun-if-changed=third_party/aom");
}
