use wasm_bindgen::prelude::*;

use crate::{WasmExtractInput, WasmExtractionConfig, WasmExtractionResult, alef_wasm_err};

/// Per-input extraction options. Page limits are checked before WebAssembly can narrow a BigInt.
#[derive(Clone, Default)]
#[wasm_bindgen]
pub struct WasmExtractInputWithOptions {
    input: WasmExtractInput,
    use_layout_for_markdown: Option<bool>,
    pdf_page_limit: Option<i64>,
}

fn page_limit(value: Option<js_sys::BigInt>) -> Result<Option<i64>, JsError> {
    value
        .map(|value| {
            i64::try_from(JsValue::from(value))
                .ok()
                .filter(|value| *value > 0 && usize::try_from(*value).is_ok())
                .ok_or_else(|| JsError::new("pdf_page_limit must be a positive integer in the supported page range"))
        })
        .transpose()
}

#[wasm_bindgen]
impl WasmExtractInputWithOptions {
    /// Takes ownership of the input handle. Assign the input property to retain the original handle.
    #[allow(non_snake_case)]
    #[wasm_bindgen(constructor)]
    pub fn new(
        input: Option<WasmExtractInput>,
        useLayoutForMarkdown: Option<bool>,
        pdfPageLimit: Option<js_sys::BigInt>,
    ) -> Result<WasmExtractInputWithOptions, JsError> {
        Ok(Self {
            input: input.unwrap_or_default(),
            use_layout_for_markdown: useLayoutForMarkdown,
            pdf_page_limit: page_limit(pdfPageLimit)?,
        })
    }

    #[wasm_bindgen(js_name = "default")]
    pub fn default_options() -> Self {
        Self::default()
    }

    /// Return an independent handle for ownership-taking APIs.
    #[wasm_bindgen(js_name = "copyForTransfer")]
    pub fn copy_for_transfer(&self) -> Self {
        self.clone()
    }

    /// Returns a detached copy. Assign the property to update the wrapped input.
    #[wasm_bindgen(getter)]
    pub fn input(&self) -> WasmExtractInput {
        self.input.clone()
    }

    #[wasm_bindgen(setter)]
    pub fn set_input(&mut self, value: &WasmExtractInput) {
        self.input = value.clone();
    }

    #[wasm_bindgen(getter, js_name = "useLayoutForMarkdown")]
    pub fn use_layout_for_markdown(&self) -> Option<bool> {
        self.use_layout_for_markdown
    }

    #[wasm_bindgen(setter, js_name = "useLayoutForMarkdown")]
    pub fn set_use_layout_for_markdown(&mut self, value: Option<bool>) {
        self.use_layout_for_markdown = value;
    }

    #[wasm_bindgen(getter, js_name = "pdfPageLimit")]
    pub fn pdf_page_limit(&self) -> Option<i64> {
        self.pdf_page_limit
    }

    #[wasm_bindgen(setter, js_name = "pdfPageLimit")]
    pub fn set_pdf_page_limit(&mut self, value: Option<js_sys::BigInt>) -> Result<(), JsError> {
        self.pdf_page_limit = page_limit(value)?;
        Ok(())
    }
}

impl From<WasmExtractInputWithOptions> for xberg::ExtractInputWithOptions {
    fn from(value: WasmExtractInputWithOptions) -> Self {
        let mut input = Self::new(value.input.into());
        input.use_layout_for_markdown = value.use_layout_for_markdown;
        input.pdf_page_limit = value.pdf_page_limit;
        input
    }
}

impl From<xberg::ExtractInputWithOptions> for WasmExtractInputWithOptions {
    fn from(value: xberg::ExtractInputWithOptions) -> Self {
        Self {
            input: value.input.into(),
            use_layout_for_markdown: value.use_layout_for_markdown,
            pdf_page_limit: value.pdf_page_limit,
        }
    }
}

/// Extract a batch whose inputs carry additional per-input options.
#[allow(clippy::missing_errors_doc)]
#[wasm_bindgen(js_name = "extractBatchWithInputOptions")]
pub async fn extract_batch_with_input_options(
    inputs: Vec<WasmExtractInputWithOptions>,
    config: Option<WasmExtractionConfig>,
) -> Result<WasmExtractionResult, JsValue> {
    let inputs_core: Vec<xberg::ExtractInputWithOptions> = inputs.into_iter().map(Into::into).collect();
    let config_core: xberg::ExtractionConfig = config.map(Into::into).unwrap_or_default();
    let result = xberg::extract_batch_with_input_options(inputs_core, &config_core)
        .await
        .map_err(alef_wasm_err)?;
    Ok(result.into())
}
