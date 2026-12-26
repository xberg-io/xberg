//! Thresholds that decide how native text and OCR or VLM reads of a PDF are merged.

pub(crate) struct OcrMergePolicy {
    /// Share of a table's cell tokens that must already be in the element stream
    /// before the table counts as represented; also the share of a table's or a
    /// paragraph's tokens a VLM region answer must carry to replace it.
    pub(crate) min_table_token_representation: f64,
    /// Cell-token count below which the containment check abstains: on a handful of
    /// tokens an incidental overlap with unrelated prose is likely, and injecting a
    /// duplicate is cheaper than dropping a real table.
    pub(crate) min_table_tokens_for_containment: usize,
    /// Native token count below which the coverage of a structured document is not measured.
    pub(crate) min_native_tokens_for_structure_coverage: usize,
    /// Share of the native tokens a structured document must hold, or the complete native text
    /// replaces it.
    pub(crate) min_structured_native_token_coverage: f64,
}

pub(crate) const OCR_MERGE_POLICY: OcrMergePolicy = OcrMergePolicy {
    min_table_token_representation: 0.90,
    min_table_tokens_for_containment: 8,
    min_native_tokens_for_structure_coverage: 20,
    min_structured_native_token_coverage: 0.70,
};
