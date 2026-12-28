pub fn patch_wpx_table_header(source: &str) -> Result<String, &'static str> {
    const CSTDDEF_INCLUDE: &str = "#include <cstddef>";
    const VECTOR_INCLUDE: &str = "#include <vector>";

    if source.contains(CSTDDEF_INCLUDE) {
        return Ok(source.to_string());
    }
    if !source.contains(VECTOR_INCLUDE) {
        return Err("WPXTable.h is missing its vector include anchor");
    }

    Ok(source.replacen(VECTOR_INCLUDE, "#include <cstddef>\n#include <vector>", 1))
}

/// A fix applied to one extracted libwpd source file before it is compiled.
pub struct SourcePatch {
    /// Path below the extracted libwpd root.
    pub file: &'static str,
    /// Upstream text the patch replaces. It must occur exactly once.
    pub anchor: &'static str,
    pub replacement: &'static str,
}

/// Upstream 0.10.4 development tells UTF-8 text apart from the header-less WP 4.2 and WP 1.x
/// formats only by multi-byte function codes, which drops documents that have none. A lone
/// continuation byte is not UTF-8 either, so it counts again. The probe also has to stop at
/// the end of the file instead of reading four bytes past a code near it.
pub const DETECTION_PATCHES: &[SourcePatch] = &[
    SourcePatch {
        file: "src/lib/WP1Heuristics.cpp",
        anchor: "\t\t\t// single character function codes, skip\n",
        replacement: "\t\t\t// single character function codes, skip\n\t\t\tinvalidUTF8 = true;\n",
    },
    SourcePatch {
        file: "src/lib/WP42Heuristics.cpp",
        anchor: "\t\t\t// single character function codes, skip\n",
        replacement: "\t\t\t// single character function codes, skip\n\t\t\tinvalidUTF8 = true;\n",
    },
    SourcePatch {
        file: "src/lib/libwpd_internal.cpp",
        anchor: "\tunsigned char buffer[4];\n\tfor (int i = 0; i < 4; ++i)\n",
        replacement: "\tunsigned char buffer[4] = {0, 0, 0, 0};\n\tfor (int i = 0; i < 4 && !input->isEnd(); ++i)\n",
    },
];

/// Upstream bounds how many sub-documents a file may make libwpd parse, but not how deeply
/// they nest, and each level is a chain of native stack frames. Real documents nest a few.
pub const NESTING_PATCHES: &[SourcePatch] = &[
    SourcePatch {
        file: "src/lib/WPXContentListener.cpp",
        anchor: "\t// Check whether the document is calling itself\n",
        replacement: "\tif (m_ps->m_subDocuments.size() >= 64)\n\t\tthrow ParseException();\n\t// Check whether the document is calling itself\n",
    },
    SourcePatch {
        file: "src/lib/WP6StylesListener.cpp",
        anchor: "\t// prevent entering in an endless loop\n",
        replacement: "\tif (oldSubDocuments.size() >= 64)\n\t\tthrow ParseException();\n\t// prevent entering in an endless loop\n",
    },
];

/// Apply `patch` to `source`, failing when the upstream text it was written for has changed.
pub fn apply_source_patch(source: &str, patch: &SourcePatch) -> Result<String, String> {
    let found = source.matches(patch.anchor).count();
    if found != 1 {
        return Err(format!(
            "{}: expected the anchor {:?} once, found it {found} times",
            patch.file, patch.anchor
        ));
    }
    Ok(source.replacen(patch.anchor, patch.replacement, 1))
}
