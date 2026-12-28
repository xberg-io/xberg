//! `XbergEngine`; a stateful handle carrying injected bridges and
//! convenience methods on top of the raw WASM exports.

use js_sys::Object;
use wasm_bindgen::prelude::*;

use crate::bridge::ner::resolve_ner_with_timeout;
use crate::bridge::ocr::resolve_ocr_with_timeout;

/// Extract an optional JS object field, returning `None` if the field is
/// missing, `null`, or `undefined`.
fn get_opt_field(obj: &Object, field: &str) -> Result<Option<Object>, JsValue> {
    let val = js_sys::Reflect::get(obj, &JsValue::from_str(field))
        .map_err(|_| JsValue::from_str(&format!("failed to read field '{field}'")))?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    val.dyn_into::<Object>()
        .map(Some)
        .map_err(|_| JsValue::from_str(&format!("field '{field}' must be an object")))
}

/// Extract an optional numeric field, returning `None` if the field is
/// missing, `null`, `undefined`, or not a number.
fn get_opt_number(obj: &Object, field: &str) -> Result<Option<f64>, JsValue> {
    let val = js_sys::Reflect::get(obj, &JsValue::from_str(field))
        .map_err(|_| JsValue::from_str(&format!("failed to read field '{field}'")))?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    Ok(val.as_f64())
}

/// Decode a caller's config, failing on any key the config does not declare.
///
/// serde-wasm-bindgen reads only the declared fields of an object it deserialises into a struct, so
/// `deny_unknown_fields` sees every key only when the object is read into a JSON value first.
fn parse_config<T: serde::de::DeserializeOwned>(config: JsValue) -> Result<T, JsValue> {
    if config.is_object() && js_sys::Reflect::has(&config, &JsValue::from_str("__wbg_ptr")).unwrap_or(false) {
        return Err(JsValue::from_str("config must be a plain object with snake_case keys"));
    }
    let json = serde_wasm_bindgen::from_value::<serde_json::Value>(config.clone())
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    reject_prototype_getters(&config)?;
    serde_json::from_value(json).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Fail on a config object, nested ones included, whose prototype declares getters.
///
/// serde-wasm-bindgen reads a JSON value from an object's own entries, so a setting exposed only by a
/// prototype getter would be dropped without an error.
fn reject_prototype_getters(value: &JsValue) -> Result<(), JsValue> {
    if !value.is_object() || js_sys::ArrayBuffer::is_view(value) {
        return Ok(());
    }
    if js_sys::Array::is_array(value) || value.is_instance_of::<js_sys::Map>() {
        return js_sys::Array::from(value)
            .iter()
            .try_for_each(|item| reject_prototype_getters(&item));
    }
    let get_key = JsValue::from_str("get");
    let mut prototype = Object::get_prototype_of(value);
    while !prototype.is_null() {
        let parent = Object::get_prototype_of(&prototype);
        // The end of the chain is `Object.prototype`, whose `__proto__` is itself a getter.
        if parent.is_null() {
            break;
        }
        for name in Object::get_own_property_names(&prototype).iter() {
            let descriptor = Object::get_own_property_descriptor(&prototype, &name);
            if js_sys::Reflect::get(&descriptor, &get_key)?.is_function() {
                return Err(JsValue::from_str("config must be a plain object with snake_case keys"));
            }
        }
        prototype = parent;
    }
    Object::values(value.unchecked_ref::<Object>())
        .iter()
        .try_for_each(|item| reject_prototype_getters(&item))
}

/// Decode an `ExtractInput`, rejecting unknown keys of the input and of its `config`.
fn parse_extract_input(input: JsValue) -> Result<xberg::ExtractInput, JsValue> {
    let config = if input.is_object() {
        js_sys::Reflect::get(&input, &JsValue::from_str("config"))
            .ok()
            .filter(|config| !config.is_undefined() && !config.is_null())
            .map(parse_config::<xberg::FileExtractionConfig>)
            .transpose()?
    } else {
        None
    };
    let mut parsed = decode_extract_input(input)?;
    if config.is_some() {
        parsed.config = config;
    }
    Ok(parsed)
}

/// Decode an `ExtractInput`, reading a `Uint8Array` `bytes` field in one copy.
///
/// serde-wasm-bindgen deserialises `Vec<u8>` through the JS iterator, one byte per call, so a large
/// document would cost seconds. The field is read with `Uint8Array::to_vec` instead and hidden from
/// serde on a shallow copy, which leaves the caller's object untouched.
fn decode_extract_input(input: JsValue) -> Result<xberg::ExtractInput, JsValue> {
    if input.is_undefined() {
        return Ok(xberg::ExtractInput::default());
    }
    if input.is_object() {
        reject_unknown_input_keys(input.unchecked_ref::<Object>())?;
    }
    let bytes_key = JsValue::from_str("bytes");
    let fast_bytes = if input.is_object() {
        js_sys::Reflect::get(&input, &bytes_key)
            .ok()
            .and_then(|value| value.dyn_into::<js_sys::Uint8Array>().ok())
    } else {
        None
    };
    let Some(fast_bytes) = fast_bytes else {
        return serde_wasm_bindgen::from_value::<xberg::ExtractInput>(input)
            .map_err(|e| JsValue::from_str(&e.to_string()));
    };
    let copy = Object::assign(&Object::new(), &input.unchecked_into::<Object>());
    js_sys::Reflect::set(&copy, &bytes_key, &JsValue::UNDEFINED)
        .map_err(|_| JsValue::from_str("failed to prepare extract input"))?;
    let mut parsed = serde_wasm_bindgen::from_value::<xberg::ExtractInput>(copy.into())
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    parsed.bytes = Some(fast_bytes.to_vec().into());
    Ok(parsed)
}

/// `serde_wasm_bindgen` reads only the declared fields of a plain object, so
/// `deny_unknown_fields` on the input never sees the other keys.
fn reject_unknown_input_keys(input: &Object) -> Result<(), JsValue> {
    const FIELDS: [&str; 8] = [
        "kind",
        "bytes",
        "uri",
        "mime_type",
        "filename",
        "config",
        "use_layout_for_markdown",
        "pdf_page_limit",
    ];
    for key in Object::keys(input).iter().filter_map(|key| key.as_string()) {
        // A wasm-bindgen class instance keeps its pointer in an own `__wbg_` property.
        if !FIELDS.contains(&key.as_str()) && !key.starts_with("__wbg_") {
            return Err(JsValue::from_str(&format!("unknown field `{key}`")));
        }
    }
    Ok(())
}

/// Stateful engine handle exposed to JS.
///
/// Constructed via `XbergEngine.new(config, injection)` where `config` may
/// contain optional settings (e.g. `bridgeTimeoutMs`) and `injection` is a
/// plain object with an optional `ocr` key.
#[wasm_bindgen]
pub struct XbergEngine {
    ner: Option<js_sys::Object>,
    ocr: Option<js_sys::Object>,
    bridge_timeout_ms: u32,
}

#[wasm_bindgen]
impl XbergEngine {
    /// Create a new engine with injected bridges.
    ///
    /// `config` may contain:
    /// - `bridgeTimeoutMs`; timeout in milliseconds for JS bridge calls
    ///   (defaults to 30,000ms if not provided)
    ///
    /// `injection` may contain:
    /// - `ner`; object with `ner(text, categories): Promise<Array<{ category, text, start, end, confidence? }>>`
    /// - `ocr`; object with `ocr(imageBytes, opts): Promise<{ text: string, lines?: Array<{ text: string, confidence: number, bbox?: { x: number, y: number, width: number, height: number } }> }>`
    ///
    /// Unknown injection keys are ignored, so hosts can pass richer injection
    /// objects shared with other engines.
    #[wasm_bindgen(constructor)]
    pub fn new(config: JsValue, injection: JsValue) -> Result<XbergEngine, JsValue> {
        let bridge_timeout_ms = if config.is_undefined() || config.is_null() {
            crate::bridge::BRIDGE_TIMEOUT_MS
        } else {
            let config_obj: Object = config
                .dyn_into()
                .map_err(|_| JsValue::from_str("config must be an object"))?;
            match get_opt_number(&config_obj, "bridgeTimeoutMs")? {
                Some(v) => {
                    if !v.is_finite() || v < 0.0 {
                        return Err(JsValue::from_str(
                            "bridgeTimeoutMs must be a non-negative, finite number",
                        ));
                    }
                    v as u32
                }
                None => crate::bridge::BRIDGE_TIMEOUT_MS,
            }
        };

        let obj: Object = if injection.is_undefined() || injection.is_null() {
            Object::new()
        } else {
            injection
                .dyn_into::<Object>()
                .map_err(|_| JsValue::from_str("injection must be an object"))?
        };

        let ner = get_opt_field(&obj, "ner")?;
        let ocr = get_opt_field(&obj, "ocr")?;

        Ok(XbergEngine {
            ner,
            ocr,
            bridge_timeout_ms,
        })
    }

    /// Extract content from a single bytes or URI input.
    ///
    /// `config` and `input.config` are plain objects with snake_case keys; an unknown key, nested
    /// ones included, is an error.
    #[allow(clippy::missing_errors_doc)]
    pub async fn extract(&self, input: JsValue, config: JsValue) -> Result<JsValue, JsValue> {
        let input_core = parse_extract_input(input)?;
        let config_core: xberg::ExtractionConfig = if config.is_undefined() {
            xberg::ExtractionConfig::default()
        } else {
            parse_config(config)?
        };
        let result = xberg::extract(input_core, &config_core)
            .await
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        let wasm_result = crate::WasmExtractionResult::from(result);
        Ok(wasm_result.into())
    }

    /// Perform Named Entity Recognition on `text` through the injected NER
    /// backend. `opts` may contain `categories`, an array of category names;
    /// unknown names are treated as custom zero-shot labels.
    ///
    /// This is the injected-backend path. To run a model inside the browser
    /// instead, load one with
    /// [`NerModel`](crate::bridge::ner_model::NerModel) and call its `detect`
    /// method directly — it needs none of the promise bridging or timeout this
    /// path provides.
    #[allow(clippy::missing_errors_doc)]
    pub async fn ner(&self, text: String, opts: JsValue) -> Result<JsValue, JsValue> {
        let categories = crate::bridge::ner::categories_from_opts(&opts);

        let entities = resolve_ner_with_timeout(self.ner.clone(), &text, &categories, self.bridge_timeout_ms)
            .await
            .map_err(|e| JsValue::from_str(&format!("{e:?}")))?;

        serde_wasm_bindgen::to_value(&entities).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// Perform OCR on image bytes, returning extracted text with per-line
    /// confidence and bounding-box geometry (when the backend provides it).
    #[allow(clippy::missing_errors_doc)]
    pub async fn ocr(&self, bytes: Vec<u8>, opts: JsValue) -> Result<JsValue, JsValue> {
        let language = if opts.is_undefined() || opts.is_null() {
            "eng".to_string()
        } else {
            js_sys::Reflect::get(&opts, &JsValue::from_str("language"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_else(|| "eng".to_string())
        };

        let result = resolve_ocr_with_timeout(self.ocr.clone(), &bytes, &language, self.bridge_timeout_ms)
            .await
            .map_err(|e| JsValue::from_str(&format!("{e:?}")))?;

        serde_wasm_bindgen::to_value(&result).map_err(|e| JsValue::from_str(&e.to_string()))
    }
}

/// RT-DETR page-layout model retained in WASM linear memory.
///
/// [`detect_layout`] parses and optimises the whole ONNX graph on every call; this handle does
/// it once in the constructor, so each [`LayoutModel::detect`] only decodes the image and runs
/// inference. Weights are caller-supplied bytes, never embedded in the `.wasm` (see
/// [`detect_layout`]).
///
/// Inference is synchronous and wasm32 is single-threaded, so `detect` holds the thread until it
/// returns; drive it from a Web Worker to avoid main-thread jank. Linear memory never shrinks, so
/// call `free()` from JS when finished to make the model's memory reusable.
///
/// ```js
/// const model = new LayoutModel(rtdetrBytes);
/// const first = model.detect(pageOne);
/// const second = model.detect(pageTwo);
/// model.free();
/// ```
#[wasm_bindgen(js_name = "LayoutModel")]
pub struct LayoutModel {
    engine: xberg::layout::LayoutEngine,
}

#[wasm_bindgen(js_class = "LayoutModel")]
impl LayoutModel {
    /// Build the model from RT-DETR `.onnx` bytes the host has already fetched.
    ///
    /// # Errors
    ///
    /// Returns a JS error if the bytes do not parse as an RT-DETR model.
    #[wasm_bindgen(constructor)]
    pub fn new(model_bytes: Vec<u8>) -> Result<LayoutModel, JsValue> {
        let engine = xberg::layout::LayoutEngine::from_rtdetr_bytes(&model_bytes, None)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        Ok(LayoutModel { engine })
    }

    /// Detect page layout in an encoded image (PNG/JPEG/…). Returns the same `DetectionResult`
    /// object as [`detect_layout`].
    ///
    /// # Errors
    ///
    /// Returns a JS error if the image cannot be decoded or inference fails.
    pub fn detect(&mut self, image_bytes: Vec<u8>) -> Result<JsValue, JsValue> {
        let result = self
            .engine
            .detect_image_bytes(&image_bytes)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        serde_wasm_bindgen::to_value(&result).map_err(|e| JsValue::from_str(&e.to_string()))
    }
}

/// PP-LCNet document-orientation model retained in WASM linear memory.
///
/// [`detect_orientation`] rebuilds the model on every call; this handle builds it on the first
/// [`OrientationModel::detect`] and reuses it afterwards. The constructor only keeps the model
/// bytes, so a malformed model surfaces from the first `detect`, not from `new`. Those bytes stay
/// resident alongside the built model until `free()` is called from JS.
///
/// Inference is synchronous; see [`LayoutModel`] for the threading and memory notes.
#[wasm_bindgen(js_name = "OrientationModel")]
pub struct OrientationModel {
    detector: xberg::doc_orientation::DocOrientationDetector,
}

#[wasm_bindgen(js_class = "OrientationModel")]
impl OrientationModel {
    /// Keep PP-LCNet `.onnx` bytes the host has already fetched.
    #[wasm_bindgen(constructor)]
    #[must_use]
    pub fn new(model_bytes: Vec<u8>) -> OrientationModel {
        OrientationModel {
            detector: xberg::doc_orientation::DocOrientationDetector::from_bytes(model_bytes, None),
        }
    }

    /// Detect the page rotation of an encoded image (PNG/JPEG/…). Returns the same
    /// `OrientationResult` object as [`detect_orientation`].
    ///
    /// # Errors
    ///
    /// Returns a JS error if the model cannot be loaded, the image cannot be decoded, or
    /// inference fails.
    pub fn detect(&self, image_bytes: Vec<u8>) -> Result<JsValue, JsValue> {
        let result = self
            .detector
            .detect_image_bytes(&image_bytes)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        serde_wasm_bindgen::to_value(&result).map_err(|e| JsValue::from_str(&e.to_string()))
    }
}

/// Detect page layout (RT-DETR) from encoded image bytes using a caller-supplied
/// ONNX model.
///
/// Both arguments are raw bytes: `imageBytes` is an encoded image (PNG/JPEG/…) and
/// `modelBytes` is the RT-DETR `.onnx` weights the JS host fetched. Weights are
/// never embedded in the `.wasm` (RT-DETR alone runs to hundreds of MB, far over
/// the CDN per-file cap), so the host fetches them and hands the bytes over here.
/// Inference runs entirely in Rust through the pure-Rust tract engine; the returned
/// value is a `DetectionResult` object (bounding boxes, classes, confidences).
///
/// This rebuilds the model on every call; for more than one image construct a
/// [`LayoutModel`] once and call its `detect`.
///
/// Only RT-DETR detection is available on WASM; the ORT-only layout models
/// (`PP-DocLayout-V3`, YOLO) and table-structure recognition (TATR, SLANeXT) are not.
#[wasm_bindgen(js_name = "detectLayout")]
#[allow(clippy::missing_errors_doc)]
pub fn detect_layout(image_bytes: Vec<u8>, model_bytes: Vec<u8>) -> Result<JsValue, JsValue> {
    LayoutModel::new(model_bytes)?.detect(image_bytes)
}

/// Detect document page orientation (PP-LCNet) from encoded image bytes using a
/// caller-supplied ONNX model.
///
/// See [`detect_layout`] for the bytes contract. Returns an `OrientationResult`
/// object with the detected rotation (0/90/180/270 degrees) and its confidence.
/// For more than one image construct an [`OrientationModel`] once.
#[wasm_bindgen(js_name = "detectOrientation")]
#[allow(clippy::missing_errors_doc)]
pub fn detect_orientation(image_bytes: Vec<u8>, model_bytes: Vec<u8>) -> Result<JsValue, JsValue> {
    OrientationModel::new(model_bytes).detect(image_bytes)
}

/// Reusable Sceptre tract OCR engine for the opt-in browser worker build.
///
/// Construction verifies and compiles caller-fetched CRAFT and Gen2 recognizer
/// models. Create and retain this object inside a Web Worker; `ocr` is
/// synchronous and CPU-intensive by design.
#[cfg(feature = "ocr-sceptre-wasm")]
#[wasm_bindgen]
pub struct SceptreOcrEngine {
    inner: xberg::sceptre_wasm::SceptreWasmEngine,
}

#[cfg(feature = "ocr-sceptre-wasm")]
#[wasm_bindgen]
impl SceptreOcrEngine {
    /// Create and warm a reader for one Sceptre Gen2 model group.
    #[wasm_bindgen(constructor)]
    pub fn new(
        detector_bytes: Vec<u8>,
        recognizer_bytes: Vec<u8>,
        language: String,
        options: JsValue,
    ) -> Result<SceptreOcrEngine, JsValue> {
        let options = if options.is_null() || options.is_undefined() {
            None
        } else {
            Some(
                serde_wasm_bindgen::from_value(options)
                    .map_err(|error| JsValue::from_str(&format!("invalid Sceptre options: {error}")))?,
            )
        };
        let inner = xberg::sceptre_wasm::SceptreWasmEngine::new(
            std::sync::Arc::from(detector_bytes),
            std::sync::Arc::from(recognizer_bytes),
            &language,
            options,
        )
        .map_err(|error| JsValue::from_str(&error.to_string()))?;
        Ok(Self { inner })
    }

    /// Recognize one encoded image with the already-warmed models.
    pub fn ocr(&self, image_bytes: Vec<u8>) -> Result<JsValue, JsValue> {
        let result = self
            .inner
            .recognize(&image_bytes)
            .map_err(|error| JsValue::from_str(&error.to_string()))?;
        serde_wasm_bindgen::to_value(&result).map_err(|error| JsValue::from_str(&error.to_string()))
    }
}

/// In-crate tests for the engine's bridge surface, run under Node via
/// `scripts/ci/wasm/run-crate-tests.sh` (which wraps `wasm-pack test --node`
/// with the import shims from `test-shims/`).
///
/// They live in this hand-written module rather than `tests/` because the
/// generated manifest builds only a `cdylib`, which integration tests cannot
/// link against. They run under Node rather than a browser because the
/// wasm-bindgen test runner's glue carries the same unresolvable `env` /
/// `wasi_snapshot_preview1` imports that `scripts/fix-wasi-imports.mjs`
/// patches out of the published package; under Node those modules can be
/// supplied via `NODE_PATH`, while the browser ESM loader offers no hook.
/// Nothing here needs a DOM.
///
/// The vitest suites under `e2e/wasm/tests/` exercise the same contract from
/// the JS side, against the built npm package.
#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use wasm_bindgen_test::*;

    use super::*;

    /// Evaluate a JS expression and return the resulting value.
    fn eval(src: &str) -> JsValue {
        js_sys::eval(src).expect("test JS snippet must evaluate")
    }

    /// Build an engine from JS expressions for the config and injection objects.
    fn engine_from(config_src: &str, injection_src: &str) -> XbergEngine {
        XbergEngine::new(eval(config_src), eval(injection_src)).expect("engine construction must succeed")
    }

    /// Read `field` off a JS object.
    fn get(obj: &JsValue, field: &str) -> JsValue {
        js_sys::Reflect::get(obj, &JsValue::from_str(field)).expect("field read must succeed")
    }

    /// Render an engine-method error into a `String` for message asserts.
    fn err_text(err: JsValue) -> String {
        err.as_string().unwrap_or_else(|| format!("{err:?}"))
    }

    #[wasm_bindgen_test]
    fn construction_with_empty_objects() {
        assert!(XbergEngine::new(eval("({})"), eval("({})")).is_ok());
    }

    #[wasm_bindgen_test]
    fn construction_with_null_config_and_injection() {
        assert!(XbergEngine::new(JsValue::NULL, JsValue::NULL).is_ok());
    }

    #[wasm_bindgen_test]
    fn construction_rejects_non_object_injection() {
        let result = XbergEngine::new(eval("({})"), JsValue::from_f64(42.0));
        assert!(result.is_err());
        assert!(err_text(result.err().unwrap()).contains("injection must be an object"));
    }

    #[wasm_bindgen_test]
    fn construction_rejects_negative_timeout() {
        let result = XbergEngine::new(eval("({ bridgeTimeoutMs: -1 })"), JsValue::NULL);
        assert!(result.is_err());
        assert!(err_text(result.err().unwrap()).contains("bridgeTimeoutMs"));
    }

    #[wasm_bindgen_test]
    async fn ocr_without_injection_errors() {
        let engine = engine_from("({})", "({})");
        let result = engine.ocr(vec![0u8; 4], JsValue::UNDEFINED).await;
        assert!(result.is_err());
        assert!(err_text(result.err().unwrap()).contains("OCR unavailable"));
    }

    #[wasm_bindgen_test]
    async fn ocr_with_empty_bytes_errors() {
        let engine = engine_from("({})", "({})");
        let result = engine.ocr(Vec::new(), JsValue::UNDEFINED).await;
        assert!(result.is_err());
        assert!(err_text(result.err().unwrap()).contains("empty"));
    }

    #[wasm_bindgen_test]
    async fn ocr_injection_without_function_errors() {
        let engine = engine_from("({})", "({ ocr: {} })");
        let result = engine.ocr(vec![0u8; 4], JsValue::UNDEFINED).await;
        assert!(result.is_err());
        assert!(err_text(result.err().unwrap()).contains("no 'ocr' function"));
    }

    #[wasm_bindgen_test]
    async fn ocr_roundtrips_text_lines_and_geometry() {
        let engine = engine_from(
            "({})",
            r#"({
                ocr: {
                    ocr: (bytes, opts) => Promise.resolve({
                        text: "hello world",
                        lines: [
                            { text: "hello", confidence: 0.9, bbox: { x: 1, y: 2, width: 30, height: 10 } },
                            { text: "world", confidence: 0.8 },
                        ],
                    }),
                },
            })"#,
        );

        let result = engine
            .ocr(vec![0u8; 4], JsValue::UNDEFINED)
            .await
            .expect("ocr must succeed");
        assert_eq!(get(&result, "text").as_string().unwrap(), "hello world");

        let lines: js_sys::Array = get(&result, "lines").dyn_into().unwrap();
        assert_eq!(lines.length(), 2);

        let first = lines.get(0);
        assert_eq!(get(&first, "text").as_string().unwrap(), "hello");
        let bbox = get(&first, "bbox");
        assert_eq!(get(&bbox, "width").as_f64().unwrap(), 30.0);

        // Line without geometry stays geometry-free rather than erroring. ~keep
        let second = lines.get(1);
        assert_eq!(get(&second, "text").as_string().unwrap(), "world");
        let second_bbox = get(&second, "bbox");
        assert!(second_bbox.is_undefined() || second_bbox.is_null());
    }

    #[wasm_bindgen_test]
    async fn ocr_missing_lines_degrades_to_empty() {
        let engine = engine_from(
            "({})",
            r#"({ ocr: { ocr: () => Promise.resolve({ text: "just text" }) } })"#,
        );

        let result = engine
            .ocr(vec![0u8; 4], JsValue::UNDEFINED)
            .await
            .expect("ocr must succeed");
        assert_eq!(get(&result, "text").as_string().unwrap(), "just text");
        let lines: js_sys::Array = get(&result, "lines").dyn_into().unwrap();
        assert_eq!(lines.length(), 0);
    }

    #[wasm_bindgen_test]
    async fn ocr_forwards_language_option() {
        let engine = engine_from(
            "({})",
            r#"({
                ocr: {
                    ocr: (bytes, opts) => {
                        globalThis.__xbergTestOcrLanguage = opts.language;
                        return Promise.resolve({ text: "" });
                    },
                },
            })"#,
        );

        engine
            .ocr(vec![0u8; 4], eval("({ language: 'deu' })"))
            .await
            .expect("ocr must succeed");
        let seen = eval("globalThis.__xbergTestOcrLanguage");
        assert_eq!(seen.as_string().unwrap(), "deu");

        engine
            .ocr(vec![0u8; 4], JsValue::UNDEFINED)
            .await
            .expect("ocr must succeed");
        let seen_default = eval("globalThis.__xbergTestOcrLanguage");
        assert_eq!(seen_default.as_string().unwrap(), "eng");
    }

    #[wasm_bindgen_test]
    async fn ner_without_injection_errors() {
        let engine = engine_from("({})", "({})");
        let result = engine.ner("some text".to_string(), JsValue::UNDEFINED).await;
        assert!(result.is_err());
        assert!(err_text(result.err().unwrap()).contains("NER unavailable"));
    }

    #[wasm_bindgen_test]
    async fn ner_roundtrips_entities() {
        let engine = engine_from(
            "({})",
            r#"({
                ner: {
                    ner: (text, categories) => Promise.resolve([
                        { category: "email", text: "alice@example.com", start: 8, end: 25, confidence: 0.95 },
                    ]),
                },
            })"#,
        );

        let result = engine
            .ner("Contact alice@example.com".to_string(), JsValue::UNDEFINED)
            .await
            .expect("ner must succeed");
        let entities: js_sys::Array = result.dyn_into().unwrap();
        assert_eq!(entities.length(), 1);

        let entity = entities.get(0);
        assert_eq!(get(&entity, "category").as_string().unwrap(), "email");
        assert_eq!(get(&entity, "text").as_string().unwrap(), "alice@example.com");
        assert_eq!(get(&entity, "start").as_f64().unwrap(), 8.0);
        assert_eq!(get(&entity, "end").as_f64().unwrap(), 25.0);
    }

    #[wasm_bindgen_test]
    async fn ner_sends_category_wire_names() {
        let engine = engine_from(
            "({})",
            r#"({
                ner: {
                    ner: (text, categories) => {
                        globalThis.__xbergTestNerCategories = categories;
                        return Promise.resolve([]);
                    },
                },
            })"#,
        );

        engine
            .ner(
                "text".to_string(),
                eval("({ categories: ['email', 'invoice_number'] })"),
            )
            .await
            .expect("ner must succeed");

        let seen: js_sys::Array = eval("globalThis.__xbergTestNerCategories").dyn_into().unwrap();
        // Built-in categories keep their snake_case names; unknown names pass
        // through as custom zero-shot labels. ~keep
        assert_eq!(seen.length(), 2);
        assert_eq!(seen.get(0).as_string().unwrap(), "email");
        assert_eq!(seen.get(1).as_string().unwrap(), "invoice_number");
    }

    #[wasm_bindgen_test]
    async fn bridge_timeout_rejects_hung_backend() {
        let engine = engine_from(
            "({ bridgeTimeoutMs: 50 })",
            r#"({ ocr: { ocr: () => new Promise(() => {}) } })"#,
        );

        let result = engine.ocr(vec![0u8; 4], JsValue::UNDEFINED).await;
        assert!(result.is_err());
        assert!(err_text(result.err().unwrap()).contains("timed out"));
    }

    /// The injection object is `this` for the bridge call, so backends written
    /// as class instances with method syntax keep their internal state.
    #[wasm_bindgen_test]
    async fn bridge_preserves_backend_this_binding() {
        let engine = engine_from(
            "({})",
            r#"({
                ocr: {
                    prefix: "seen:",
                    ocr(bytes, opts) {
                        return Promise.resolve({ text: this.prefix + opts.language });
                    },
                },
            })"#,
        );

        let result = engine
            .ocr(vec![0u8; 4], JsValue::UNDEFINED)
            .await
            .expect("ocr must succeed");
        assert_eq!(get(&result, "text").as_string().unwrap(), "seen:eng");
    }

    // Layout/orientation run entirely in Rust (tract) on caller-supplied ONNX
    // bytes. Exercising them against real RT-DETR/PP-LCNet weights needs
    // hundreds of MB of models fetched at runtime, which the JS-side vitest e2e
    // covers; here we assert the wired byte path rejects invalid model bytes
    // gracefully (a JS error, never a wasm panic/trap). ~keep

    #[wasm_bindgen_test]
    fn extract_input_reads_uint8array_bytes_without_mutating_the_caller_object() {
        let input = eval(r#"({ kind: "bytes", bytes: new Uint8Array([1, 2, 3, 250]) })"#);

        let parsed = parse_extract_input(input.clone()).expect("input parses");

        assert_eq!(parsed.bytes.as_deref(), Some(&[1_u8, 2, 3, 250][..]));
        assert!(get(&input, "bytes").is_instance_of::<js_sys::Uint8Array>());
    }

    #[wasm_bindgen_test]
    fn extract_input_still_reads_plain_array_bytes() {
        let input = eval(r#"({ kind: "bytes", bytes: [4, 5, 6] })"#);

        let parsed = parse_extract_input(input).expect("input parses");

        assert_eq!(parsed.bytes.as_deref(), Some(&[4_u8, 5, 6][..]));
    }

    #[wasm_bindgen_test]
    fn extract_input_rejects_an_unknown_key_beside_uint8array_bytes() {
        let input = eval(r#"({ kind: "bytes", bytes: new Uint8Array([1]), mime: "x" })"#);

        let error = parse_extract_input(input).expect_err("unknown key");

        assert_eq!(err_text(error), "unknown field `mime`");
    }

    #[wasm_bindgen_test]
    fn extract_input_rejects_an_unknown_key_without_byte_array() {
        let input = eval(r#"({ kind: "uri", uri: "a.pdf", mime: "x" })"#);

        let error = parse_extract_input(input).expect_err("unknown key");

        assert_eq!(err_text(error), "unknown field `mime`");
    }

    #[wasm_bindgen_test]
    fn extract_input_accepts_every_declared_key() {
        let input = eval(
            r#"({ kind: "uri", bytes: undefined, uri: "a.pdf", mime_type: "application/pdf",
                  filename: "a.pdf", config: undefined, use_layout_for_markdown: true, pdf_page_limit: 2 })"#,
        );

        let parsed = parse_extract_input(input).expect("input parses");

        assert_eq!(parsed.uri.as_deref(), Some("a.pdf"));
        assert_eq!(parsed.use_layout_for_markdown, Some(true));
        assert_eq!(parsed.pdf_page_limit, Some(2));
    }

    #[wasm_bindgen_test]
    async fn extract_rejects_an_unknown_config_key_at_any_depth() {
        let engine = engine_from("({})", "({})");
        for (config, key) in [
            (r#"({ outputFormat: "plain" })"#, "outputFormat"),
            (r#"({ security_limits: { maxContentSize: 1 } })"#, "maxContentSize"),
            (r#"({ redaction: { customTerms: [] } })"#, "customTerms"),
        ] {
            let input = eval(r#"({ kind: "bytes", bytes: new Uint8Array([97]), mime_type: "text/plain" })"#);

            let error = engine.extract(input, eval(config)).await.expect_err("unknown key");

            let message = err_text(error);
            assert!(message.contains(&format!("unknown field `{key}`")), "{message}");
        }
    }

    #[wasm_bindgen_test]
    async fn extract_accepts_a_declared_config_key() {
        let engine = engine_from("({})", "({})");
        let input = eval(r#"({ kind: "bytes", bytes: new Uint8Array([97]), mime_type: "text/plain" })"#);

        let config =
            eval(r#"({ output_format: "plain", security_limits: { max_content_size: 1024 }, ocr: undefined })"#);

        assert!(engine.extract(input, config).await.is_ok());
    }

    #[wasm_bindgen_test]
    async fn extract_rejects_a_config_read_through_prototype_getters() {
        let engine = engine_from("({})", "({})");
        for config in [
            r#"(new (class { get output_format() { return "plain"; } })())"#,
            r#"({ security_limits: new (class { get max_content_size() { return 1; } })() })"#,
        ] {
            let input = eval(r#"({ kind: "bytes", bytes: new Uint8Array([97]), mime_type: "text/plain" })"#);

            let error = engine.extract(input, eval(config)).await.expect_err("getter config");

            assert_eq!(err_text(error), "config must be a plain object with snake_case keys");
        }
    }

    #[wasm_bindgen_test]
    async fn extract_accepts_a_class_instance_with_own_fields() {
        let engine = engine_from("({})", "({})");
        let input = eval(r#"({ kind: "bytes", bytes: new Uint8Array([97]), mime_type: "text/plain" })"#);

        let config = eval(r#"(new (class { output_format = "plain"; })())"#);

        assert!(engine.extract(input, config).await.is_ok());
    }

    #[wasm_bindgen_test]
    fn extract_input_rejects_an_unknown_key_in_its_config() {
        let input = eval(r#"({ kind: "uri", uri: "a.pdf", config: { outputFormat: "plain" } })"#);

        let error = parse_extract_input(input).expect_err("unknown key");

        let message = err_text(error);
        assert!(message.contains("unknown field `outputFormat`"), "{message}");
    }

    #[wasm_bindgen_test]
    fn detect_layout_rejects_invalid_model_bytes() {
        let result = detect_layout(vec![0u8; 8], b"not an onnx model".to_vec());
        assert!(result.is_err());
    }

    #[wasm_bindgen_test]
    fn detect_orientation_errors_on_invalid_input() {
        // Orientation loads its model lazily, so this fails at image decode;
        // either way the wired path must surface an error, not trap. ~keep
        let result = detect_orientation(vec![0u8; 8], b"not an onnx model".to_vec());
        assert!(result.is_err());
    }

    #[wasm_bindgen_test]
    fn layout_model_rejects_invalid_model_bytes() {
        assert!(LayoutModel::new(b"not an onnx model".to_vec()).is_err());
    }

    #[wasm_bindgen_test]
    fn orientation_model_errors_on_invalid_input() {
        let model = OrientationModel::new(b"not an onnx model".to_vec());
        assert!(model.detect(vec![0u8; 8]).is_err());
    }

    /// Read a model file named by an environment variable under Node.
    ///
    /// The real weights run to hundreds of MB and are not in the repository, so the
    /// retained-handle tests need `XBERG_WASM_TEST_RTDETR`, `XBERG_WASM_TEST_ORIENTATION` and
    /// `XBERG_WASM_TEST_IMAGE` set; CI does not set them, and the tests then return early. ~keep
    fn env_file(var: &str) -> Option<Vec<u8>> {
        let path = eval(&format!("process.env.{var}")).as_string()?;
        let read = js_sys::Function::new_with_args(
            "p",
            "return new Uint8Array(process.getBuiltinModule('fs').readFileSync(p))",
        );
        let value = read
            .call1(&JsValue::NULL, &JsValue::from_str(&path))
            .expect("model file readable");
        Some(value.unchecked_into::<js_sys::Uint8Array>().to_vec())
    }

    fn json(value: &JsValue) -> String {
        js_sys::JSON::stringify(value).expect("result serialises").into()
    }

    #[wasm_bindgen_test]
    fn layout_handle_matches_free_function_across_two_calls() {
        let (Some(model_bytes), Some(image)) = (env_file("XBERG_WASM_TEST_RTDETR"), env_file("XBERG_WASM_TEST_IMAGE"))
        else {
            return;
        };
        let expected = json(&detect_layout(image.clone(), model_bytes.clone()).expect("free function"));
        assert!(expected.contains("detections"), "unexpected result shape: {expected}");

        let mut model = LayoutModel::new(model_bytes).expect("model builds");
        assert_eq!(json(&model.detect(image.clone()).expect("first call")), expected);
        assert_eq!(json(&model.detect(image).expect("second call")), expected);
    }

    #[wasm_bindgen_test]
    fn orientation_handle_matches_free_function_across_two_calls() {
        let (Some(model_bytes), Some(image)) = (
            env_file("XBERG_WASM_TEST_ORIENTATION"),
            env_file("XBERG_WASM_TEST_IMAGE"),
        ) else {
            return;
        };
        let expected = json(&detect_orientation(image.clone(), model_bytes.clone()).expect("free function"));
        assert!(expected.contains("degrees"), "unexpected result shape: {expected}");

        let model = OrientationModel::new(model_bytes);
        assert_eq!(json(&model.detect(image.clone()).expect("first call")), expected);
        assert_eq!(json(&model.detect(image).expect("second call")), expected);
    }

    #[cfg(feature = "ocr-sceptre-wasm")]
    #[wasm_bindgen_test]
    fn sceptre_rejects_non_gen2_group_before_model_loading() {
        let result = SceptreOcrEngine::new(vec![0_u8; 8], vec![0_u8; 8], "arabic".to_string(), JsValue::UNDEFINED);
        assert!(result.is_err());
    }
}
