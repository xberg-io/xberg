//! On/off flag pairs: `--x` turns a setting on and `--no-x` turns it off.
//!
//! Each pair flattens into [`ExtractionOverrides`](super::ExtractionOverrides) and reads as
//! `Option<bool>`, so a setting neither flag names keeps the value from the config. When both
//! are given, the last one wins.

macro_rules! switch {
    (
        $(#[cfg($cfg:meta)])?
        $name:ident {
            $on_id:tt = $on:tt: $on_help:tt,
            $off_id:tt = $off:tt: $off_help:tt $(,)?
        }
    ) => {
        // A doc comment here would become the help text of every command that flattens the pair. ~keep
        $(#[cfg($cfg)])?
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::Args)]
        pub struct $name {
            #[doc = $on_help]
            #[arg(id = $on_id, long = $on, overrides_with = $off_id)]
            on: bool,
            #[doc = $off_help]
            #[arg(id = $off_id, long = $off, overrides_with = $on_id)]
            off: bool,
        }

        $(#[cfg($cfg)])?
        impl $name {
            pub fn value(self) -> Option<bool> {
                if self.on {
                    Some(true)
                } else if self.off {
                    Some(false)
                } else {
                    None
                }
            }
        }

        $(#[cfg($cfg)])?
        impl From<Option<bool>> for $name {
            fn from(value: Option<bool>) -> Self {
                Self {
                    on: value == Some(true),
                    off: value == Some(false),
                }
            }
        }
    };
}

switch! {
    #[cfg(feature = "ocr-surface")]
    OcrSwitch {
        "ocr" = "ocr": "Enable OCR, configuring the default backend (tesseract) when the config names none.",
        "no_ocr" = "no-ocr": "Disable OCR and remove its configuration.",
    }
}

switch! {
    #[cfg(feature = "ocr-surface")]
    ForceOcrSwitch {
        "force_ocr" = "force-ocr": "Force OCR even if text extraction succeeds.",
        "no_force_ocr" = "no-force-ocr": "Do not force OCR, overriding the config.",
    }
}

switch! {
    #[cfg(feature = "ocr-surface")]
    DisableOcrSwitch {
        "disable_ocr" = "disable-ocr": "Disable OCR entirely (even for images).",
        "no_disable_ocr" = "no-disable-ocr": "Allow OCR, overriding a config that disables it.",
    }
}

switch! {
    NoCacheSwitch {
        "no_cache" = "no-cache": "Disable extraction result caching.",
        "cache" = "cache": "Cache extraction results, overriding the config.",
    }
}

switch! {
    #[cfg(feature = "ocr-surface")]
    OcrAutoRotateSwitch {
        "ocr_auto_rotate" = "ocr-auto-rotate": "Rotate images before OCR based on detected orientation.",
        "no_ocr_auto_rotate" = "no-ocr-auto-rotate": "Do not rotate images before OCR.",
    }
}

switch! {
    #[cfg(feature = "ocr-surface")]
    OcrNoCacheSwitch {
        "ocr_no_cache" = "ocr-no-cache": "Bypass the on-disk OCR result cache: neither read nor write it.",
        "ocr_cache" = "ocr-cache": "Use the on-disk OCR result cache, overriding the config.",
    }
}

switch! {
    #[cfg(any(feature = "core-cli", feature = "analysis"))]
    ChunkSwitch {
        "chunk" = "chunk": "Enable text chunking.",
        "no_chunk" = "no-chunk": "Disable text chunking.",
    }
}

switch! {
    IncludeStructureSwitch {
        "include_structure" = "include-structure": "Include hierarchical document structure in results.",
        "no_include_structure" = "no-include-structure": "Leave document structure out of results.",
    }
}

switch! {
    StrictParseSwitch {
        "strict_parse" = "strict-parse": "Fail on unparseable YAML/JSON/TOML/XML and on table-cell or XML-entity limit hits.",
        "no_strict_parse" = "no-strict-parse": "Fall back to plain text with a warning on unparseable input.",
    }
}

switch! {
    SpreadsheetFinalViewSwitch {
        "spreadsheet_final_view" = "spreadsheet-final-view": "For XLS/XLSX: extract what a reader sees in the saved workbook.",
        "no_spreadsheet_final_view" = "no-spreadsheet-final-view": "For XLS/XLSX: extract the raw saved cells.",
    }
}

switch! {
    #[cfg(feature = "analysis")]
    QualitySwitch {
        "quality" = "quality": "Enable quality post-processing.",
        "no_quality" = "no-quality": "Disable quality post-processing.",
    }
}

switch! {
    #[cfg(feature = "analysis")]
    DetectLanguageSwitch {
        "detect_language" = "detect-language": "Enable language detection on extracted text.",
        "no_detect_language" = "no-detect-language": "Disable language detection.",
    }
}

switch! {
    #[cfg(feature = "layout-detection")]
    LayoutSwitch {
        "layout" = "layout": "Enable layout detection with default model settings (RT-DETR v2).",
        "no_layout" = "no-layout": "Disable layout detection.",
    }
}

switch! {
    ExtractPagesSwitch {
        "extract_pages" = "extract-pages": "Extract pages as a separate array in results.",
        "no_extract_pages" = "no-extract-pages": "Do not return a separate pages array.",
    }
}

switch! {
    PageMarkersSwitch {
        "page_markers" = "page-markers": "Insert page marker comments into the main content string.",
        "no_page_markers" = "no-page-markers": "Do not insert page markers.",
    }
}

switch! {
    ExtractImagesSwitch {
        "extract_images" = "extract-images": "Enable image extraction from documents.",
        "no_extract_images" = "no-extract-images": "Disable image extraction.",
    }
}

switch! {
    #[cfg(feature = "pdf-surface")]
    PdfExtractImagesSwitch {
        "pdf_extract_images" = "pdf-extract-images": "Extract images embedded in PDF pages.",
        "no_pdf_extract_images" = "no-pdf-extract-images": "Do not extract images from PDF pages.",
    }
}

switch! {
    #[cfg(feature = "pdf-surface")]
    PdfExtractTablesSwitch {
        "pdf_extract_tables" = "pdf-extract-tables": "Extract tables from PDF (default).",
        "no_pdf_extract_tables" = "no-pdf-extract-tables": "Do not extract tables from PDF.",
    }
}

switch! {
    #[cfg(all(feature = "pdf-surface", feature = "ocr-surface"))]
    PdfOcrInlineImagesSwitch {
        "pdf_ocr_inline_images" = "pdf-ocr-inline-images": "OCR extracted inline images and inject results into the document.",
        "no_pdf_ocr_inline_images" = "no-pdf-ocr-inline-images": "Do not OCR inline images.",
    }
}

switch! {
    #[cfg(feature = "pdf-surface")]
    PdfExtractMetadataSwitch {
        "pdf_extract_metadata" = "pdf-extract-metadata": "Extract PDF metadata (title, author, etc.).",
        "no_pdf_extract_metadata" = "no-pdf-extract-metadata": "Do not extract PDF metadata.",
    }
}
