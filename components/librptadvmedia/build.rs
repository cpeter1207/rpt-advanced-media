//! Bind the released file and speech headers and our own descriptor together.
use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=RPTADV_INCLUDE_DIR");
    // Test builds read the installed language package or its extracted staging directory.
    println!("cargo:rerun-if-env-changed=RPTADV_TEST_PACKAGE_DIR");
    let package = env::var("RPTADV_TEST_PACKAGE_DIR")
        .unwrap_or_else(|_| "/usr/share/rpt-advanced/messages/v1".into());
    println!("cargo:rustc-env=RPTADV_TEST_PACKAGE_DIR={package}");
    let include = env::var("RPTADV_INCLUDE_DIR").unwrap_or_else(|_| "/usr/include".into());
    bindgen::Builder::default()
        .header("include/rptadvmedia/rptadvmedia.h")
        .header("include/rptadvmedia/rptadvmedia_catalog.h")
        .header("include/rptadvmedia/rptadvmedia_projection.h")
        .header_contents("rptadv_loader.h", "#include <dlfcn.h>")
        .clang_arg("-D_GNU_SOURCE")
        .clang_arg(format!("-I{include}"))
        .allowlist_type("rptadv_.*")
        .allowlist_type("Dl_info")
        .allowlist_var("RTLD_(NOLOAD|NOW|LOCAL)")
        .allowlist_function("dl(addr|open|sym|close)")
        .allowlist_var("RPTADV_.*")
        .allowlist_function("rptadv_(file|speech)_adapter_descriptor")
        .prepend_enum_name(false)
        .generate_comments(false)
        .layout_tests(false)
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
        .generate()
        .expect("bind the media preparation and installed provider headers")
        .write_to_file(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("abi.rs"))
        .unwrap();
}
