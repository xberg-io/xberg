//! Source hash behind the extraction cache generation, shared by the build scripts of `xberg` and
//! of the workspace crates whose code can change extraction output.
//!
//! Each of those crates is published on its own and a build script cannot read outside its package,
//! so every one holds a copy of this file. A test in `xberg` compares the copies byte for byte.

use std::path::Path;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// 16 hex digits over the files named by `inputs`, each a file or a directory below `root`.
///
/// Only the paths relative to `root` and the contents count, so every checkout of one source tree
/// gives one value. A `\r\n` hashes as `\n`, so a `core.autocrlf` checkout matches an LF one, and
/// hidden files are skipped. The hash is FNV-1a, whose value no toolchain release changes.
///
/// # Panics
///
/// Panics when an input is missing or unreadable: a hash over part of the sources would let results
/// from different code share cache entries.
pub fn source_hash(root: &Path, inputs: &[&str]) -> String {
    let mut files = Vec::new();
    for input in inputs {
        collect_files(root, input, &mut files);
    }
    files.sort();

    let mut hash = FNV_OFFSET_BASIS;
    for relative in &files {
        let path = root.join(relative);
        let content = std::fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        let normalised: Vec<u8> = content
            .iter()
            .enumerate()
            .filter(|&(index, &byte)| !(byte == b'\r' && content.get(index + 1) == Some(&b'\n')))
            .map(|(_, &byte)| byte)
            .collect();
        hash = fold(hash, relative.as_bytes());
        hash = fold(hash, &[0]);
        hash = fold(hash, &(normalised.len() as u64).to_le_bytes());
        hash = fold(hash, &normalised);
    }
    format!("{hash:016x}")
}

fn fold(hash: u64, bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(hash, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME))
}

fn collect_files(root: &Path, relative: &str, files: &mut Vec<String>) {
    let path = root.join(relative);
    if path.is_file() {
        files.push(relative.to_owned());
        return;
    }
    let entries = std::fs::read_dir(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    for entry in entries {
        let name = entry
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
            .file_name()
            .into_string()
            .unwrap_or_else(|name| panic!("non-UTF-8 source file name {name:?} in {}", path.display()));
        if !name.starts_with('.') {
            collect_files(root, &format!("{relative}/{name}"), files);
        }
    }
}
