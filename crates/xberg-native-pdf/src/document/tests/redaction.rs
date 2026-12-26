use super::super::*;

#[test]
fn test_filter_leaked_metadata_clean_text() {
    let text = "This is normal text without any metadata patterns.";
    let result = PdfDocument::filter_leaked_metadata(text);
    assert_eq!(result, text);
}

#[test]
fn test_filter_leaked_metadata_removes_whitepoint() {
    let text = "Hello World\nWhitePoint [ 0.95 1.0 1.09 ]\nMore text";
    let result = PdfDocument::filter_leaked_metadata(text);
    assert!(result.contains("Hello World"));
    assert!(result.contains("More text"));
    assert!(!result.contains("WhitePoint"));
}

#[test]
fn test_filter_leaked_metadata_removes_calrgb() {
    let text = "Text\nCalRGB /WhitePoint [ 1 1 1 ]\nMore";
    let result = PdfDocument::filter_leaked_metadata(text);
    assert!(result.contains("Text"));
    assert!(result.contains("More"));
    assert!(!result.contains("CalRGB"));
}

#[test]
fn test_filter_leaked_metadata_preserves_normal_lines() {
    let text = "The Matrix is a movie\nGamma rays from space";
    // These lines contain metadata keywords but not in metadata format ~keep
    let result = PdfDocument::filter_leaked_metadata(text);
    // "The Matrix is a movie" should be preserved (doesn't start with "Matrix") ~keep
    assert!(result.contains("The Matrix is a movie"));
}

#[test]
fn test_filter_leaked_metadata_blackpoint() {
    let text = "BlackPoint [ 0 0 0 ]";
    let result = PdfDocument::filter_leaked_metadata(text);
    assert!(result.trim().is_empty());
}

#[test]
fn test_filter_leaked_metadata_gamma() {
    let text = "Some text\nGamma [ 2.2 2.2 2.2 ]\nMore text";
    let result = PdfDocument::filter_leaked_metadata(text);
    assert!(!result.contains("Gamma"));
    assert!(result.contains("Some text"));
    assert!(result.contains("More text"));
}

#[test]
fn test_filter_leaked_metadata_matrix_start_line() {
    let text = "Matrix [ 1 0 0 1 0 0 ]";
    let result = PdfDocument::filter_leaked_metadata(text);
    assert!(result.trim().is_empty());
}

#[test]
fn test_filter_leaked_metadata_calgray() {
    let text = "CalGray /WhitePoint [ 1 1 1 ]";
    let result = PdfDocument::filter_leaked_metadata(text);
    assert!(!result.contains("CalGray"));
}

#[test]
fn should_keep_lines_that_name_a_key_without_its_number_array() {
    for text in [
        "Matrix",
        "Gamma",
        "WhitePoint",
        "Matrix [A] is symmetric",
        "Gamma [ 2.2 ]",
        "Gamma 2.2",
        "Matrix [ 1 0 0 1 0 0 ] is the identity",
        "WhitePoint /something",
        "WhitePoint << /Key /Value >>",
        "CalRGB",
    ] {
        let page = format!("Sample\n{text}\nBlood");
        assert_eq!(PdfDocument::filter_leaked_metadata(&page), page);
    }
}

#[test]
fn should_drop_a_line_holding_a_whole_colour_space_dictionary() {
    let text = "Text\nCalRGB << /WhitePoint [ 0.95 1 1.09 ] /Gamma [ 2.2 2.2 2.2 ] >>\nMore";
    assert_eq!(PdfDocument::filter_leaked_metadata(text), "Text\nMore");
}

#[test]
fn should_drop_a_gray_dictionary_with_its_single_gamma() {
    let text = "Text\nCalGray << /WhitePoint [ 0.95 1 1.09 ] /Gamma 2.2 >>\nMore";
    assert_eq!(PdfDocument::filter_leaked_metadata(text), "Text\nMore");
}
