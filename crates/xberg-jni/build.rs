fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = |key| std::env::var(key).unwrap_or_default();
    // Devices with 16 KB memory pages load only 64-bit libraries linked for them. Passed here because
    // a RUSTFLAGS environment variable, which CI sets, replaces the rustflags of `.cargo/config.toml`. ~keep
    if target("CARGO_CFG_TARGET_OS") == "android" && target("CARGO_CFG_TARGET_POINTER_WIDTH") == "64" {
        println!("cargo:rustc-link-arg-cdylib=-Wl,-z,max-page-size=16384");
    }
}
