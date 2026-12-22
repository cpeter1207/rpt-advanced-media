//! Reuse the station's released rate converter for non-native storage rates.
use bindgen::callbacks::{EnumVariantCustomBehavior, EnumVariantValue, ParseCallbacks};
use std::{env, path::PathBuf};

// Storage treats all nonzero statuses as failure. Keep the header's integer ABI.
#[derive(Debug)]
struct Status;
impl ParseCallbacks for Status {
    fn enum_variant_behavior(
        &self,
        _: Option<&str>,
        _: &str,
        _: EnumVariantValue,
    ) -> Option<EnumVariantCustomBehavior> {
        Some(EnumVariantCustomBehavior::Hide)
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=RPTADV_INCLUDE_DIR");
    let include = env::var("RPTADV_INCLUDE_DIR").unwrap_or_else(|_| "/usr/include".into());
    println!("cargo:rustc-link-lib=dylib=rate_adjusting_pcm_ring3");
    bindgen::Builder::default()
        .header(format!(
            "{include}/rate_adjusting_pcm_ring3/rate_adjusting_pcm_ring3.h"
        ))
        .allowlist_function("rpcr3_descriptor")
        .allowlist_var("RPCR3_ABI_VERSION")
        .parse_callbacks(Box::new(Status))
        .generate_comments(false)
        .layout_tests(false)
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
        .generate()
        .expect("bind the installed rate converter")
        .write_to_file(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("ring.rs"))
        .unwrap();
}
