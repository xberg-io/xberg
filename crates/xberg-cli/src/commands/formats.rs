//! Format reporting for `xberg formats`.
//!
//! [`xberg::list_supported_formats`] returns the core's *static* format catalogue: it is built
//! from an ungated `FORMATS` table in `xberg::core::mime`, so it reports the same formats no
//! matter which cargo features were compiled into the binary. Every extractor, by contrast, is
//! registered behind a `#[cfg(feature = ...)]` gate in `xberg::extractors::register_default_extractors`.
//!
//! The two therefore disagree for any build that is not the full feature set, and the catalogue
//! advertises formats that `extract` then rejects with `UnsupportedFormat`. Observed on a
//! `--no-default-features` build of this CLI: `xberg formats` listed `docx`, `pdf` and `xlsx`,
//! while `xberg extract` on each of them failed with
//! `Unsupported format: application/vnd.openxmlformats-officedocument.wordprocessingml.document`.
//! The same mismatch is what GH#1387 reports against the .NET binding for `xlsx`.
//!
//! This module resolves the catalogue against the extractor registry, which is populated from
//! those `#[cfg(feature = ...)]` gates, so the reported list is derived from what the running
//! binary actually compiled in. Reading the registry rather than restating the gates in a
//! CLI-side table means the two cannot drift apart as extractors are added or re-gated.
//!
//! Related: GH#1387 reports the same over-reporting through the .NET binding, which reads the
//! same static catalogue. Fixing it there means routing that binding through the registry too.

use anyhow::{Context, Result};
use xberg::{SupportedFormat, list_supported_formats};

/// The extension column of the text table: a type without a file extension shows `-`.
pub fn extension_label(extension: &str) -> String {
    if extension.is_empty() {
        "-".to_string()
    } else {
        format!(".{extension}")
    }
}

/// Return the formats this binary can actually extract.
///
/// The static catalogue is filtered down to entries whose MIME type resolves to a registered
/// extractor, so a format is reported only when the feature providing its extractor was compiled
/// in. Wildcard registrations (for example `image/*`) resolve through the registry's own
/// fallback, so families are handled without special-casing here.
///
/// The returned entries keep the catalogue's ordering (sorted by extension) and its
/// [`SupportedFormat`] shape, so the `--format json` and `--format toon` output shapes are
/// unchanged — only over-reported rows disappear.
pub fn compiled_in_formats() -> Result<Vec<SupportedFormat>> {
    // The registry is filled lazily on first extraction, so on a cold process it is empty and
    // every lookup below would miss — reporting no formats at all.
    xberg::extractors::ensure_initialized()
        .context("Failed to initialize the extractor registry while listing supported formats")?;

    let registry = xberg::plugins::registry::get_document_extractor_registry();
    let registered = registry.read();

    Ok(list_supported_formats()
        .into_iter()
        .filter(|format| registered.get(&format.mime_type).is_ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extensions() -> Vec<String> {
        compiled_in_formats()
            .expect("listing compiled-in formats must succeed")
            .into_iter()
            .map(|format| format.extension)
            .collect()
    }

    fn contains(extensions: &[String], extension: &str) -> bool {
        extensions.iter().any(|candidate| candidate == extension)
    }

    #[test]
    fn should_label_a_type_without_an_extension_with_a_dash() {
        assert_eq!(extension_label("pdf"), ".pdf");
        assert_eq!(extension_label(""), "-");
    }

    /// Formats backed by an unconditionally registered extractor must always be reported.
    #[test]
    fn compiled_in_formats_always_reports_ungated_formats() {
        let extensions = extensions();

        for extension in ["txt", "md", "csv", "json"] {
            assert!(
                contains(&extensions, extension),
                "'{extension}' has an ungated extractor and must always be reported; got {extensions:?}"
            );
        }
    }

    /// The reported list must track the feature set: formats whose extractor was compiled out
    /// must disappear rather than being advertised and then failing at extraction time.
    #[test]
    fn compiled_in_formats_tracks_the_compiled_feature_set() {
        let extensions = extensions();

        if cfg!(feature = "pdf-surface") {
            assert!(
                contains(&extensions, "pdf"),
                "the `pdf-surface` feature is enabled, so 'pdf' must be reported; got {extensions:?}"
            );
        } else {
            assert!(
                !contains(&extensions, "pdf"),
                "the `pdf-surface` feature is disabled, so 'pdf' must not be advertised; got {extensions:?}"
            );
        }

        // `formats-no-heic` is what pulls `xberg/excel` and `xberg/office` in; `pdf-surface`
        // alone does not, which makes these two the discriminator between the feature sets.
        for extension in ["docx", "xlsx"] {
            if cfg!(feature = "formats-no-heic") {
                assert!(
                    contains(&extensions, extension),
                    "the `formats-no-heic` feature is enabled, so '{extension}' must be reported; got {extensions:?}"
                );
            } else {
                assert!(
                    !contains(&extensions, extension),
                    "the `formats-no-heic` feature is disabled, so '{extension}' must not be advertised; \
                     this is the GH#1387 mismatch; got {extensions:?}"
                );
            }
        }
    }

    /// `list_supported_formats` already resolves the catalogue against the extractor registry,
    /// so the CLI's own registry filter must be the identity on it: it may never drop or add a
    /// row, whatever feature set was compiled in. (Over-reporting of compiled-out formats is
    /// covered by `compiled_in_formats_tracks_the_compiled_feature_set`.)
    #[test]
    fn compiled_in_formats_is_a_subset_of_the_static_catalogue() {
        let compiled_in = compiled_in_formats().expect("listing compiled-in formats must succeed");
        let catalogue = list_supported_formats();

        assert!(!catalogue.is_empty(), "the catalogue must list the ungated formats");
        assert_eq!(
            compiled_in
                .iter()
                .map(|f| (&f.extension, &f.mime_type))
                .collect::<Vec<_>>(),
            catalogue
                .iter()
                .map(|f| (&f.extension, &f.mime_type))
                .collect::<Vec<_>>(),
            "the CLI filter must agree with the registry-resolved catalogue"
        );
    }
}
