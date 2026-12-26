//! Regression test for https://github.com/xberg-io/xberg/issues/229
//!
//! `core/mime.rs` advertises `application/wordperfect` as an alias of the
//! WordPerfect canonical MIME type (`application/vnd.wordperfect`), and
//! `application/x-quarto` as an alias of the Quarto canonical MIME type
//! (`text/x-quarto`). `DocumentExtractorRegistry` looks a known alias up under its
//! canonical type, so both spellings must reach the same extractor.

#[cfg(feature = "wordperfect")]
#[test]
fn wordperfect_alias_mime_resolves_to_wordperfect_extractor() {
    use xberg::extractors::ensure_initialized;
    use xberg::plugins::registry::get_document_extractor_registry;

    ensure_initialized().expect("failed to initialize default extractors");

    let registry = get_document_extractor_registry();
    let registry = registry.read();

    // Canonical MIME type must resolve.
    let canonical = registry
        .get("application/vnd.wordperfect")
        .expect("canonical WordPerfect MIME type must resolve to an extractor, not UnsupportedFormat");
    assert_eq!(canonical.name(), "wordperfect-extractor");

    // The alias declared in core/mime.rs must resolve to the same extractor.
    let aliased = registry
        .get("application/wordperfect")
        .expect("application/wordperfect (declared as an alias in core/mime.rs) must resolve to an extractor, not UnsupportedFormat");
    assert_eq!(aliased.name(), "wordperfect-extractor");
}

/// `application/x-quarto` is declared as an alias of `text/x-quarto` in
/// `core/mime.rs`, so it routes to the same extractor as the canonical string.
#[test]
fn quarto_alias_mime_resolves_to_markdown_extractor() {
    use xberg::extractors::ensure_initialized;
    use xberg::plugins::registry::get_document_extractor_registry;

    ensure_initialized().expect("failed to initialize default extractors");

    let registry = get_document_extractor_registry();
    let registry = registry.read();

    let canonical = registry
        .get("text/x-quarto")
        .expect("canonical Quarto MIME type must resolve to an extractor, not UnsupportedFormat");
    assert_eq!(canonical.name(), "markdown-extractor");

    let aliased = registry
        .get("application/x-quarto")
        .expect("application/x-quarto (declared as an alias in core/mime.rs) must resolve to an extractor, not UnsupportedFormat");
    assert_eq!(aliased.name(), "markdown-extractor");
}
