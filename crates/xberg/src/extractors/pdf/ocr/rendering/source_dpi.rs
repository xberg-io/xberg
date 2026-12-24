/// A fixed description of why the backend rejected an image. The raw error stays in the debug
/// log: backend errors can carry paths and library detail that a result must not expose.
pub(super) fn failure_cause(error: &crate::XbergError) -> &'static str {
    if error.to_string().contains("max_content_size") {
        "exceeds security_limits.max_content_size"
    } else {
        match error {
            crate::XbergError::Ocr { .. } => "the OCR backend failed",
            crate::XbergError::Parsing { .. } | crate::XbergError::ImageProcessing { .. } => {
                "the image could not be decoded"
            }
            _ => "the image was rejected",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::XbergError;

    #[test]
    fn failure_causes_name_a_class_and_never_the_backend_text() {
        let limit = XbergError::Ocr {
            message: "Tesseract failed at /home/user/tessdata: exceeds security_limits.max_content_size".into(),
            source: None,
        };
        let engine = XbergError::Ocr {
            message: "cannot open /home/user/tessdata/eng.traineddata".into(),
            source: None,
        };
        assert_eq!(failure_cause(&limit), "exceeds security_limits.max_content_size");
        assert_eq!(failure_cause(&engine), "the OCR backend failed");
        for cause in [failure_cause(&limit), failure_cause(&engine)] {
            assert!(!cause.contains('/'));
        }
    }
}
