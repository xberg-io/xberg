use super::super::*;
use super::pdf_fixtures::*;
use crate::annotations::{LinkAction, LinkDestination};

#[test]
fn test_decode_pdf_text_string_utf16be() {
    let bytes = vec![0xFE, 0xFF, 0x00, 0x41, 0x00, 0x42];
    let result = PdfDocument::decode_pdf_text_string(&bytes);
    assert_eq!(result, "AB");
}

#[test]
fn test_decode_pdf_text_string_utf16le() {
    let bytes = vec![0xFF, 0xFE, 0x41, 0x00, 0x42, 0x00];
    let result = PdfDocument::decode_pdf_text_string(&bytes);
    assert_eq!(result, "AB");
}

#[test]
fn test_decode_pdf_text_string_pdfdoc_encoding() {
    let bytes = vec![0x48, 0x65, 0x6C, 0x6C, 0x6F];
    let result = PdfDocument::decode_pdf_text_string(&bytes);
    assert_eq!(result, "Hello");
}

#[test]
fn test_decode_pdf_text_string_empty() {
    let bytes: Vec<u8> = vec![];
    let result = PdfDocument::decode_pdf_text_string(&bytes);
    assert_eq!(result, "");
}

#[test]
fn test_strip_xhtml_tags_basic() {
    let xhtml = "<p>Hello <b>World</b></p>";
    let result = PdfDocument::strip_xhtml_tags(xhtml);
    assert_eq!(result, "Hello World");
}

#[test]
fn test_strip_xhtml_tags_no_tags() {
    let text = "Plain text without any tags";
    let result = PdfDocument::strip_xhtml_tags(text);
    assert_eq!(result, text);
}

#[test]
fn test_strip_xhtml_tags_empty() {
    assert_eq!(PdfDocument::strip_xhtml_tags(""), "");
}

#[test]
fn test_strip_xhtml_tags_nested() {
    let xhtml = "<div><p><span style='color: red'>Red text</span></p></div>";
    let result = PdfDocument::strip_xhtml_tags(xhtml);
    assert_eq!(result, "Red text");
}

#[test]
fn test_parse_string_value_static_string() {
    let obj = Object::String(b"Hello".to_vec());
    let result = PdfDocument::parse_string_value_static(Some(&obj));
    assert!(result.is_some());
    assert_eq!(result.unwrap(), "Hello");
}

#[test]
fn test_parse_string_value_static_name() {
    let obj = Object::Name("MyName".to_string());
    let result = PdfDocument::parse_string_value_static(Some(&obj));
    assert_eq!(result, Some("MyName".to_string()));
}

#[test]
fn test_parse_string_value_static_integer() {
    let obj = Object::Integer(42);
    let result = PdfDocument::parse_string_value_static(Some(&obj));
    assert_eq!(result, Some("42".to_string()));
}

#[test]
fn test_parse_string_value_static_real() {
    let obj = Object::Real(std::f64::consts::PI);
    let result = PdfDocument::parse_string_value_static(Some(&obj));
    assert!(result.is_some());
    let s = result.unwrap();
    assert!(s.starts_with("3.14"));
}

#[test]
fn test_parse_string_value_static_null() {
    let obj = Object::Null;
    let result = PdfDocument::parse_string_value_static(Some(&obj));
    assert!(result.is_none());
}

#[test]
fn test_parse_string_value_static_none() {
    let result = PdfDocument::parse_string_value_static(None);
    assert!(result.is_none());
}

#[test]
fn test_decode_pdf_text_string_utf8_bom() {
    // PDF 2.0 allows UTF-8 text strings introduced by an EF BB BF BOM.
    let bytes = vec![0xEF, 0xBB, 0xBF, b'H', b'e', b'l', b'l', b'o'];
    let result = PdfDocument::decode_pdf_text_string(&bytes);
    assert_eq!(result, "Hello");
}

#[test]
fn test_decode_pdf_text_string_plain_ascii() {
    let result = PdfDocument::decode_pdf_text_string(b"Hello World");
    assert_eq!(result, "Hello World");
}

#[test]
fn test_decode_pdf_text_string_with_special_chars() {
    let bytes = vec![128u8];
    let result = PdfDocument::decode_pdf_text_string(&bytes);
    assert!(result.contains('\u{2022}'));
}

#[test]
fn test_strip_xhtml_tags_self_closing() {
    assert_eq!(PdfDocument::strip_xhtml_tags("Hello<br/>World"), "HelloWorld");
}

#[test]
fn test_strip_xhtml_tags_with_attributes() {
    assert_eq!(
        PdfDocument::strip_xhtml_tags("<p class=\"body\">Content</p>"),
        "Content"
    );
}

#[test]
fn test_strip_xhtml_tags_multiple() {
    assert_eq!(
        PdfDocument::strip_xhtml_tags("<b>Bold</b> and <i>Italic</i>"),
        "Bold and Italic"
    );
}

#[test]
fn test_parse_string_value_static_boolean() {
    assert!(PdfDocument::parse_string_value_static(Some(&Object::Boolean(true))).is_none());
}

#[test]
fn test_parse_string_value_static_array() {
    assert!(PdfDocument::parse_string_value_static(Some(&Object::Array(vec![]))).is_none());
}

#[test]
fn test_oc_name_ocg_utf16le_bom() {
    // Regression for the reuse of decode_pdf_text_string: the previous
    // inline reader only handled UTF-16BE and fell back to latin-1,
    // mangling UTF-16LE-encoded layer names. The shared helper decodes
    // the LE BOM correctly. ~keep
    let doc = oc_test_doc();
    let dict = ocg_dict(utf16_string("ÁREA-Ø", false));
    assert_eq!(doc.read_oc_name(dict.as_dict().unwrap(), 8).as_deref(), Some("ÁREA-Ø"));
}

#[test]
fn warm_annotation_walks_borrow_the_cached_page_and_annotation_dictionaries() {
    let pdf = super::common::pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
        "<< /Type /Page /Parent 2 0 R /Annots 4 0 R >>",
        "[5 0 R 6 0 R]",
        "<< /Type /Annot /Subtype /FreeText /Rect [10 10 150 40] /Contents (Stamped note) >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /V (Typed value) /Rect [10 60 150 90] >>",
    ]);
    let doc = PdfDocument::from_bytes(pdf).unwrap();

    let walk = |doc: &PdfDocument| {
        let mut text = String::new();
        doc.append_non_widget_annotation_text(0, &mut text);
        (
            text,
            doc.annotation_content_spans(0).len(),
            doc.extract_widget_spans(0).len(),
        )
    };
    let cold = walk(&doc);
    assert_eq!(cold.0.trim(), "Stamped note");
    assert_eq!((cold.1, cold.2), (1, 1));

    let copies_before = doc.cached_object_clone_count();
    assert_eq!(walk(&doc), cold);
    assert_eq!(
        doc.cached_object_clone_count(),
        copies_before,
        "warm annotation walks must not deep-copy the cached annotation array or dictionaries"
    );
}

#[test]
fn warm_get_annotations_does_not_copy_cached_objects() {
    let pdf = super::common::pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
        "<< /Type /Page /Parent 2 0 R /Annots 4 0 R >>",
        "[5 0 R 6 0 R 8 0 R 10 0 R]",
        "<< /Type /Annot /Subtype /FreeText /Rect [10 10 150 40] /Contents (Stamped note) >>",
        "<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [10 60 150 90] >>",
        "<< /FT /Tx /V (Inherited value) >>",
        "<< /Type /Annot /Subtype /Link /Rect [10 100 150 120] /A 9 0 R >>",
        "<< /S /URI /URI (https://example.com/) >>",
        "<< /Type /Annot /Subtype /Link /Rect [10 130 150 150] /Dest 11 0 R >>",
        // A page number, not a page reference: resolving a reference copies the catalog. ~keep
        "[0 /Fit]",
    ]);
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    let summary = |doc: &PdfDocument| {
        doc.get_annotations(0)
            .unwrap()
            .into_iter()
            .map(|annotation| {
                (
                    annotation.contents,
                    annotation.field_value,
                    annotation.action,
                    annotation.destination,
                )
            })
            .collect::<Vec<_>>()
    };
    let cold = summary(&doc);
    assert_eq!(
        cold,
        [
            (Some("Stamped note".to_string()), None, None, None),
            (None, Some("Inherited value".to_string()), None, None),
            (
                None,
                None,
                Some(LinkAction::Uri("https://example.com/".to_string())),
                None
            ),
            (
                None,
                None,
                None,
                Some(LinkDestination::Explicit {
                    page: 0,
                    fit_type: "Fit".to_string(),
                    params: Vec::new(),
                }),
            ),
        ]
    );

    // Resolving the page reference copies the catalog; reading the annotations adds no copy. ~keep
    let before_lookup = doc.cached_object_clone_count();
    doc.get_page_ref(0).unwrap();
    let lookup_copies = doc.cached_object_clone_count() - before_lookup;
    let copies_before = doc.cached_object_clone_count();
    assert_eq!(summary(&doc), cold);
    assert_eq!(
        doc.cached_object_clone_count() - copies_before,
        lookup_copies,
        "a warm get_annotations must add no load_object copy beyond the page lookup"
    );
}

#[test]
fn annotation_consumers_share_one_page_summary_and_raw_dictionary() {
    let pdf = super::common::pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R 6 0 R] >>",
        "<< /Type /Annot /Subtype /FreeText /Rect [10 10 150 40] /Contents (Stamped note) >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /V (Typed value) /Rect [10 60 150 90] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /V (Second value) /Rect [10 100 150 130] >>",
    ]);
    let doc = PdfDocument::from_bytes(pdf).unwrap();

    let read_all = |doc: &PdfDocument| {
        let mut text = String::new();
        doc.append_non_widget_annotation_text(0, &mut text);
        let annotations = doc.get_annotations(0).unwrap();
        (
            text,
            doc.annotation_content_spans(0).len(),
            doc.extract_widget_spans(0).len(),
            annotations
                .iter()
                .map(|annotation| annotation.contents.clone())
                .collect::<Vec<_>>(),
            annotations
                .iter()
                .map(|annotation| annotation.field_value.clone())
                .collect::<Vec<_>>(),
        )
    };
    let cold = read_all(&doc);
    assert_eq!(cold.0.trim(), "Stamped note");
    assert_eq!((cold.1, cold.2), (1, 2));
    assert_eq!(cold.3, [Some("Stamped note".to_string()), None, None]);
    assert_eq!(
        cold.4,
        [None, Some("Typed value".to_string()), Some("Second value".to_string())]
    );
    assert_eq!(
        doc.annotation_summary_build_count_runtime(),
        1,
        "every annotation consumer must reuse the same per-page summary"
    );

    let first = doc.get_annotations(0).unwrap();
    let second = doc.get_annotations(0).unwrap();
    assert_eq!(doc.annotation_summary_build_count_runtime(), 1);
    assert_eq!(read_all(&doc), cold);
    assert_eq!(doc.annotation_summary_build_count_runtime(), 1);

    let summary = doc.page_annotation_summary(0).unwrap();
    for (index, entry) in summary.entries().iter().enumerate() {
        let cached = entry.shared_raw_dict();
        let first_dict = first[index].raw_dict.as_ref().expect("raw_dict is populated");
        let second_dict = second[index].raw_dict.as_ref().expect("raw_dict is populated");
        assert!(
            Arc::ptr_eq(first_dict, second_dict),
            "reading the same page twice must reuse the cached raw dictionary"
        );
        assert!(
            Arc::ptr_eq(first_dict, &cached),
            "get_annotations must share the cached annotation dictionary, not clone it per call"
        );
    }
}

#[test]
fn limiting_pages_drops_cached_annotation_summaries() {
    let pdf = super::common::pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [5 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R] >>",
        "<< /Type /Annot /Subtype /FreeText /Rect [10 10 150 40] /Contents (First page) >>",
        "<< /Type /Annot /Subtype /FreeText /Rect [10 10 150 40] /Contents (Second page) >>",
    ]);
    let mut doc = PdfDocument::from_bytes(pdf).unwrap();
    assert_eq!(doc.get_annotations(1).unwrap().len(), 1);
    assert_eq!(doc.annotation_summary_build_count_runtime(), 1);

    assert_eq!(doc.limit_pages(1).unwrap(), Some(2));
    assert!(doc.get_annotations(1).is_err(), "pages past the limit are refused");
    assert_eq!(doc.get_annotations(0).unwrap().len(), 1);
    assert_eq!(
        doc.annotation_summary_build_count_runtime(),
        2,
        "limit_pages must drop annotation summaries cached for the previous page set"
    );
}

#[test]
fn annotation_dictionaries_written_inline_in_annots_are_read() {
    let pdf = super::common::pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [<< /Type /Annot /Subtype /FreeText /Rect [10 10 150 40] \
         /Contents (Inline note) >> 4 0 R] >>",
        "<< /Type /Annot /Subtype /FreeText /Rect [10 60 150 90] /Contents (Referenced note) >>",
    ]);
    let doc = PdfDocument::from_bytes(pdf).unwrap();
    let contents: Vec<_> = doc
        .get_annotations(0)
        .unwrap()
        .into_iter()
        .map(|annotation| annotation.contents)
        .collect();
    assert_eq!(
        contents,
        [Some("Inline note".to_string()), Some("Referenced note".to_string())]
    );
}

#[test]
fn hidden_inline_widget_with_indirect_flags_is_not_printed() {
    // `0` is the control: the same widget, not hidden, prints its value.
    for (flags, printed) in [("0", true), ("2", false)] {
        let pdf = super::common::pdf_from_objects(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [<< /Type /Annot /Subtype /Widget /FT /Tx /F 4 0 R \
             /Rect [10 10 150 40] /V (Secret value) >>] >>",
            flags,
        ]);
        let doc = PdfDocument::from_bytes(pdf).unwrap();
        let text = doc.extract_text(0).unwrap();
        assert_eq!(text.contains("Secret value"), printed, "/F {flags}: {text:?}");
    }
}
