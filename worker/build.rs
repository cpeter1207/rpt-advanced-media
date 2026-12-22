//! Bind the released file and speech headers and the installed media preparer together.
use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=RPTADV_INCLUDE_DIR");
    let include = env::var("RPTADV_INCLUDE_DIR").unwrap_or_else(|_| "/usr/include".into());
    println!("cargo:rerun-if-env-changed=RPTADV_ADAPTER_DIR");
    let dir = env::var("RPTADV_ADAPTER_DIR").unwrap_or_else(|_| {
        format!(
            "/usr/lib/{}-linux-gnu/rpt_advanced",
            env::var("CARGO_CFG_TARGET_ARCH").unwrap()
        )
    });
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=dylib=rptadvmedia");
    println!("cargo:rustc-link-lib=dylib=rptadv_file_adapter");
    println!("cargo:rustc-link-lib=dylib=rptadv_speech_adapter");
    bindgen::Builder::default()
        .header(format!("{include}/rptadvmedia/rptadvmedia.h"))
        .clang_arg(format!("-I{include}"))
        .allowlist_type("rptadv_media_step_kind")
        .allowlist_var("RPTADV_MEDIA_PREPARER_ABI_VERSION")
        .allowlist_function("rptadv_(file|speech)_adapter_descriptor")
        .allowlist_function("rptadv_media_descriptor_v1")
        .allowlist_function("rptadv_media_open_readonly_fd_v1")
        .generate_comments(false)
        .layout_tests(false)
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
        .generate()
        .expect("bind the media preparation and installed provider headers")
        .write_to_file(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("abi.rs"))
        .unwrap();
}
