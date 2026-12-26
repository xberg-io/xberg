mod source_hash;

/// Publishes the hash of this crate's sources to its library as `XBERG_SOURCE_HASH`.
fn emit_source_hash() {
    const INPUTS: &[&str] = &["src", "Cargo.toml", "build.rs", "source_hash.rs"];
    for input in INPUTS {
        println!("cargo::rerun-if-changed={input}");
    }
    let root = std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR unset");
    let hash = source_hash::source_hash(std::path::Path::new(&root), INPUTS);
    println!("cargo::rustc-env=XBERG_SOURCE_HASH={hash}");
}

fn main() {
    emit_source_hash();
}
