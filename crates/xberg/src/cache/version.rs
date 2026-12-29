//! Cache-key version tag folded into every on-disk cache key.
//!
//! A cached extraction result is only valid for the code and the build that
//! produced it. Neither the content hash (bytes of the input) nor the config
//! hash (the `ExtractionConfig`) changes when *extraction behaviour* changes
//! — a fixed extractor, a reordered pipeline stage, a new post-processor — so
//! without this tag an entry written before the fix is served forever, and the
//! bug it encodes outlives its own fix.
//!
//! The tag mixes in:
//! - `CARGO_PKG_VERSION` — the crate version.
//! - The cache generation: `XBERG_SOURCE_HASH`, a hash of this crate's sources
//!   that `build.rs` derives (see `source_hash.rs`), and the same hash of every
//!   workspace crate this build links (`LINKED_SOURCE_HASHES`). It needs no
//!   git metadata, so it also separates published, vendored and Docker builds.
//! - `XBERG_BUILD_ID` — a best-effort per-build identifier baked in by
//!   `build.rs` (see that file's `build_id` for the full derivation and its
//!   git-SHA / dirty-tree / env-override precedence, and for the cases —
//!   Docker builds, crates.io/docs.rs tarball builds — where it is `""`). It
//!   covers what the source hashes cannot see in a git checkout, such as a
//!   dependency updated in `Cargo.lock`.
//! - `XBERG_FEATURE_HASH` — the enabled cargo features, because a build with more
//!   features can produce output that another build of the same commit cannot.
//! - The debug/release profile bit (`cfg!(debug_assertions)`) — a debug and
//!   a release binary built from the identical commit must not silently
//!   share entries if they ever diverge in output; the bit costs nothing to
//!   include even when they don't.
//!
//! Every cache key is therefore prefixed with this tag. Changing any of these
//! inputs makes all previously written entries unreachable; they age out
//! through the normal cleanup pass.

// The build script's hash, compiled into the tests as well. ~keep
#[cfg(test)]
#[path = "../../source_hash.rs"]
mod source_hash;

/// Source hashes of the workspace crates this build links whose code can change extraction output.
/// Each `cfg` matches features and targets under which `Cargo.toml` enables the dependency.
const LINKED_SOURCE_HASHES: &[&str] = &[
    #[cfg(all(feature = "candle-ocr", not(target_arch = "wasm32")))]
    xberg_candle_ocr::SOURCE_HASH,
    #[cfg(any(feature = "ner-onnx", feature = "ner-candle-backend"))]
    xberg_gliner::SOURCE_HASH,
    #[cfg(feature = "wordperfect")]
    xberg_libwpd::SOURCE_HASH,
    #[cfg(feature = "static-embeddings")]
    xberg_model2vec::SOURCE_HASH,
    #[cfg(feature = "pdf-native")]
    xberg_native_pdf::SOURCE_HASH,
    #[cfg(all(
        any(feature = "paddle-ocr-ort", feature = "paddle-ocr-tract"),
        not(target_arch = "wasm32")
    ))]
    xberg_paddle_ocr::SOURCE_HASH,
    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    xberg_tesseract::SOURCE_HASH,
];

/// Number of hex characters in the cache version tag.
const VERSION_TAG_HEX_LEN: usize = 8;

/// The version tag of this build's cache entries: 8 hex characters, constant for one binary.
///
/// A [`CacheBackend`](crate::engine::seams::CacheBackend) that keys its own entries mixes this
/// in. It changes with the crate version, the extraction sources, the build id (when known),
/// the enabled feature set and the debug/release profile.
#[cfg_attr(alef, alef(skip))]
pub fn cache_version_tag() -> &'static str {
    static TAG: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    TAG.get_or_init(|| {
        derive_tag(
            env!("CARGO_PKG_VERSION"),
            &generation(),
            env!("XBERG_BUILD_ID"),
            env!("XBERG_FEATURE_HASH"),
            cfg!(debug_assertions),
        )
    })
    .as_str()
}

/// The source hash of this crate, then those of the linked workspace crates.
fn generation() -> Vec<&'static str> {
    let mut hashes = vec![env!("XBERG_SOURCE_HASH")];
    hashes.extend_from_slice(LINKED_SOURCE_HASHES);
    hashes
}

fn derive_tag(
    crate_version: &str,
    generation: &[&str],
    build_id: &str,
    feature_hash: &str,
    debug_profile: bool,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(crate_version.as_bytes());
    hasher.update(b"\x00");
    for source_hash in generation {
        hasher.update(source_hash.as_bytes());
        hasher.update(b"\x00");
    }
    hasher.update(build_id.as_bytes());
    hasher.update(b"\x00");
    hasher.update(feature_hash.as_bytes());
    hasher.update(b"\x00");
    hasher.update(&[debug_profile as u8]);
    hex::encode(&hasher.finalize().as_bytes()[..VERSION_TAG_HEX_LEN / 2])
}

/// Prefix `cache_key` with the cache-key version tag (see [`cache_version_tag`]).
///
/// The result stays a single safe filename component: the tag is hex, and the
/// separator is `-`, so `Path::file_stem` on `<tag>-<key>.msgpack` round-trips
/// back to the versioned key.
#[cfg(any(not(target_arch = "wasm32"), test))]
pub(crate) fn versioned_cache_key(cache_key: &str) -> String {
    format!("{}-{}", cache_version_tag(), cache_key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_is_eight_lowercase_hex_characters() {
        let tag = cache_version_tag();
        assert_eq!(tag.len(), VERSION_TAG_HEX_LEN, "tag was {tag:?}");
        assert!(
            tag.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "tag was {tag:?}"
        );
    }

    #[test]
    fn tag_is_stable_across_calls() {
        assert_eq!(cache_version_tag(), cache_version_tag());
    }

    #[test]
    fn versioned_key_prefixes_the_tag_and_preserves_the_key() {
        let versioned = versioned_cache_key("deadbeefdeadbeefdeadbeefdeadbeef");
        assert_eq!(
            versioned,
            format!("{}-deadbeefdeadbeefdeadbeefdeadbeef", cache_version_tag())
        );
        assert!(versioned.ends_with("-deadbeefdeadbeefdeadbeefdeadbeef"));
    }

    #[test]
    fn versioned_key_is_deterministic_for_equal_keys_and_distinct_for_different_keys() {
        assert_eq!(versioned_cache_key("aaaa"), versioned_cache_key("aaaa"));
        assert_ne!(versioned_cache_key("aaaa"), versioned_cache_key("bbbb"));
    }

    #[test]
    fn versioned_key_stays_a_single_path_component() {
        let versioned = versioned_cache_key("deadbeef");
        assert!(!versioned.contains('/'), "{versioned}");
        assert!(!versioned.contains('\\'), "{versioned}");
        assert_eq!(
            std::path::Path::new(&format!("{versioned}.msgpack"))
                .file_stem()
                .and_then(|s| s.to_str()),
            Some(versioned.as_str()),
            "file_stem must round-trip back to the versioned key"
        );
    }

    const VERSION: &str = env!("CARGO_PKG_VERSION");

    fn tag(generation: &[&str], build_id: &str, feature_hash: &str, debug_profile: bool) -> String {
        derive_tag(VERSION, generation, build_id, feature_hash, debug_profile)
    }

    #[test]
    fn the_tag_is_derived_from_the_values_of_this_build() {
        let expected = tag(
            &generation(),
            env!("XBERG_BUILD_ID"),
            env!("XBERG_FEATURE_HASH"),
            cfg!(debug_assertions),
        );
        assert_eq!(cache_version_tag(), expected);
    }

    #[test]
    fn a_changed_generation_changes_the_tag() {
        let current = tag(&["aaaa", "bbbb"], "", "", false);
        assert_ne!(current, tag(&["aaaa", "cccc"], "", "", false), "a linked crate changed");
        assert_ne!(current, tag(&["cccc", "bbbb"], "", "", false), "this crate changed");
        assert_ne!(current, tag(&["aaaa"], "", "", false), "a crate is no longer linked");
    }

    #[test]
    fn bumping_the_crate_version_changes_the_tag() {
        assert_ne!(
            derive_tag(VERSION, &["aaaa"], "", "", false),
            derive_tag("0.0.0-test", &["aaaa"], "", "", false)
        );
    }

    // These prove that the formula reacts to each input, not that two compiled binaries receive
    // different inputs, which one test process cannot observe. ~keep
    #[test]
    fn different_build_ids_produce_different_tags() {
        assert_ne!(
            tag(&["aaaa"], "sha-aaaaaaaa", "", false),
            tag(&["aaaa"], "sha-bbbbbbbb", "", false)
        );
    }

    #[test]
    fn different_feature_sets_produce_different_tags() {
        assert_ne!(
            tag(&["aaaa"], "sha", "aaaaaaaa", false),
            tag(&["aaaa"], "sha", "bbbbbbbb", false)
        );
    }

    #[test]
    fn debug_and_release_profiles_produce_different_tags_for_the_same_build_id() {
        assert_ne!(
            tag(&["aaaa"], "sha-cccccccc", "", true),
            tag(&["aaaa"], "sha-cccccccc", "", false)
        );
    }

    /// A build script that did not rerun after a source edit leaves a stale hash behind.
    #[test]
    fn the_compiled_generation_is_the_hash_of_the_sources() {
        let inputs = ["src", "stopwords", "Cargo.toml", "build.rs", "source_hash.rs"];
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(env!("XBERG_SOURCE_HASH"), source_hash::source_hash(root, &inputs));
    }

    fn hash_of(files: &[(&str, &str)]) -> String {
        let root = tempfile::tempdir().expect("temp dir");
        for (name, content) in files {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("create dir");
            std::fs::write(path, content).expect("write source");
        }
        source_hash::source_hash(root.path(), &["src"])
    }

    #[test]
    fn the_source_hash_depends_on_paths_and_contents_only() {
        let files = [("src/a.rs", "fn a() {}\n"), ("src/sub/b.rs", "fn b() {}\n")];
        let hash = hash_of(&files);

        assert_eq!(hash.len(), 16, "{hash}");
        assert_eq!(hash, hash_of(&files), "another checkout path");
        assert_eq!(
            hash,
            hash_of(&[("src/a.rs", "fn a() {}\r\n"), ("src/sub/b.rs", "fn b() {}\r\n")]),
            "a CRLF checkout"
        );
        assert_eq!(
            hash,
            hash_of(&[files[0], files[1], ("src/.hidden", "x")]),
            "a hidden file"
        );
        assert_ne!(hash, hash_of(&[("src/a.rs", "fn a() { }\n"), files[1]]), "an edit");
        assert_ne!(hash, hash_of(&[files[0], ("src/sub/c.rs", "fn b() {}\n")]), "a rename");
        assert_ne!(hash, hash_of(&[files[0]]), "a removed file");
    }

    /// Each published crate holds its own copy of the hash, and the copies must agree.
    #[test]
    fn every_copy_of_the_source_hash_is_identical() {
        let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let expected = include_str!("../../source_hash.rs").replace("\r\n", "\n");
        for copy in [
            "crates/xberg-candle-ocr",
            "crates/xberg-gliner",
            "crates/xberg-libwpd",
            "crates/xberg-native-pdf",
            "crates/xberg-paddle-ocr",
            "crates/xberg-tesseract",
            "vendored/model2vec-rs",
        ] {
            let path = workspace.join(copy).join("source_hash.rs");
            let content =
                std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
            assert_eq!(content.replace("\r\n", "\n"), expected, "{}", path.display());
        }
    }
}
