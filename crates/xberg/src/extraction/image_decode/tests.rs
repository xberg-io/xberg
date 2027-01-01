use std::collections::BTreeMap;
use std::path::Path;

use image::ImageEncoder;

use super::*;

fn grayscale_png(width: u32, height: u32) -> Vec<u8> {
    let pixels = vec![127_u8; usize::try_from(u64::from(width) * u64::from(height)).unwrap()];
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&pixels, width, height, image::ExtendedColorType::L8)
        .expect("encode grayscale PNG");
    bytes
}

fn decode_for_encode_under_test(
    bytes: &[u8],
    limits: &SecurityLimits,
    additional_bytes_per_pixel: u64,
) -> Result<image::DynamicImage> {
    let image = decode_standard_image_with_security_limits(bytes, limits)?;
    validate_dynamic_image_additional_live_bytes(&image, limits, additional_bytes_per_pixel, 0)?;
    Ok(image)
}

#[test]
fn encode_decode_rejects_peak_when_output_buffer_exceeds_budget() {
    let bytes = grayscale_png(10, 10);
    let limits = SecurityLimits {
        max_content_size: 399,
        ..Default::default()
    };

    let error = decode_for_encode_under_test(&bytes, &limits, 3)
        .expect_err("100-byte luma plus 300-byte encoded-output budget must exceed 399 bytes");

    assert!(matches!(error, XbergError::Validation { .. }));
}

#[test]
fn rgb_decode_rejects_peak_when_source_alone_fits() {
    let bytes = grayscale_png(10, 10);
    let limits = SecurityLimits {
        max_content_size: 399,
        ..Default::default()
    };

    let error = decode_standard_rgb8_with_security_limits(&bytes, &limits)
        .expect_err("100-byte luma plus 300-byte RGB conversion must exceed 399 bytes");

    assert!(matches!(error, XbergError::Validation { .. }));
    assert!(error.to_string().contains("live image-processing bytes"));
}

#[test]
fn rgb_decode_accepts_peak_at_exact_budget() {
    let bytes = grayscale_png(10, 10);
    let exact_peak = bytes.len() + 400;
    let limits = SecurityLimits {
        max_content_size: exact_peak,
        ..Default::default()
    };

    let rgb =
        decode_standard_rgb8_with_security_limits(&bytes, &limits).expect("the exact source-plus-RGB peak must fit");

    assert_eq!(rgb.dimensions(), (10, 10));
    assert_eq!(rgb.as_raw().len(), 300);
}

#[test]
fn rgb_decode_counts_still_live_encoded_input() {
    let bytes = grayscale_png(10, 10);
    let limits = SecurityLimits {
        max_content_size: bytes.len() + 399,
        ..Default::default()
    };

    let error = decode_standard_rgb8_with_security_limits(&bytes, &limits)
        .expect_err("encoded input must remain in the live peak during pixel conversion");

    assert!(matches!(error, XbergError::Validation { .. }));
}

#[test]
fn luma_decode_rejects_peak_when_rgba_source_alone_fits() {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&[0_u8; 400], 10, 10, image::ExtendedColorType::Rgba8)
        .expect("encode RGBA PNG");
    let limits = SecurityLimits {
        max_content_size: 499,
        ..Default::default()
    };

    let error = decode_standard_luma8_with_security_limits(&bytes, &limits)
        .expect_err("400-byte RGBA plus 100-byte luma conversion must exceed 499 bytes");

    assert!(matches!(error, XbergError::Validation { .. }));
    assert!(error.to_string().contains("live image-processing bytes"));
}

#[cfg(feature = "captioning-onnx")]
#[test]
fn pixel_capped_rgb_decode_admits_a_non_square_image_within_the_pixel_cap() {
    let image = decode_standard_rgb8_within_pixels(&grayscale_png(40, 10), 400).expect("400 pixels fit a 400 cap");
    assert_eq!(image.dimensions(), (40, 10));
    assert_eq!(image.get_pixel(0, 0).0, [127, 127, 127]);
}

#[cfg(feature = "captioning-onnx")]
#[test]
fn pixel_capped_rgb_decode_refuses_an_image_over_the_pixel_cap() {
    let error = decode_standard_rgb8_within_pixels(&grayscale_png(40, 10), 399).expect_err("400 pixels exceed 399");
    assert!(matches!(error, XbergError::Validation { .. }));
}

fn budget_of(max_content_size: usize) -> ImageDecodeBudget {
    ImageDecodeBudget::from_security_limits(&SecurityLimits {
        max_content_size,
        ..Default::default()
    })
}

#[test]
fn budget_admits_a_pixel_count_over_budget_when_the_byte_count_fits() {
    // GH#1761 crossing point: the budget is a number of BYTES, so a
    // 10_000-pixel image whose decoded form is 500 bytes is within a
    // 1_000-byte budget. Comparing the pixel count against it rejected
    // this. Every caller today also passes a byte count >= the pixel
    // count, so only a test at the crossing point can see the unit
    // mismatch. ~keep
    budget_of(1_000)
        .validate(100, 100, 500)
        .expect("10_000 pixels decoding to 500 bytes fits a 1_000-byte budget");
}

#[test]
fn budget_still_rejects_a_byte_count_over_budget() {
    let error = budget_of(1_000)
        .validate(10, 10, 1_001)
        .expect_err("1_001 bytes must not fit a 1_000-byte budget");

    assert!(matches!(error, XbergError::Validation { .. }));
    assert!(error.to_string().contains("live image-processing bytes"));
}

#[test]
fn budget_accepts_a_byte_count_exactly_at_the_budget() {
    budget_of(1_000)
        .validate(10, 10, 1_000)
        .expect("a byte count exactly at the budget must fit");
}

#[test]
fn budget_rejects_a_zero_dimension() {
    // `validate` doubles as the zero-dimension guard; a zero extent is
    // malformed input regardless of how few bytes it claims. ~keep
    assert!(budget_of(1_000).validate(0, 10, 1).is_err());
    assert!(budget_of(1_000).validate(10, 0, 1).is_err());
    assert!(budget_of(1_000).validate(0, 0, 0).is_err());
}

#[test]
fn budget_handles_the_largest_representable_dimension_product() {
    // u32::MAX squared is 18_446_744_065_119_617_025, just under
    // u64::MAX, so widening both extents to u64 makes the product
    // unrepresentable-by-construction impossible. The `checked_mul` in
    // `validate` is therefore a backstop for a future widening of the
    // dimension types, not a branch reachable from u32 input — this test
    // pins the arithmetic that makes it unreachable, and shows such an
    // image is still refused on its byte count. ~keep
    assert!(u64::from(u32::MAX).checked_mul(u64::from(u32::MAX)).is_some());

    let error = budget_of(1_000)
        .validate(u32::MAX, u32::MAX, u64::MAX)
        .expect_err("a maximal image's byte count must exceed the budget");

    assert!(matches!(error, XbergError::Validation { .. }));
}

#[test]
fn source_audit_detects_aliases_multiline_calls_and_decoder_families() {
    let source = r#"
        use image::load_from_memory as decode_pixels;
        fn decode_all(bytes: &[u8], cursor: std::io::Cursor<&[u8]>) {
            let _ = image::
                load_from_memory(bytes);
            let _ = decode_pixels(bytes);
            let _ = image::codecs::png::PngDecoder::new(cursor);
            let _ = image::codecs::bmp::BmpDecoder::new_without_file_header(cursor);
            let _ = tiff::decoder::Decoder::new(cursor);
            let _ = sceptre::Image::from_bytes(bytes);
            let _ = heifer::decode_rgba8(bytes, &options);
        }
    "#;

    let calls = direct_decoder_calls(source);

    assert_eq!(calls.len(), 7, "every direct decoder family must be denied");
}

#[test]
fn source_audit_recognizes_image_reader_open() {
    let source = r#"
        fn unchecked(path: &std::path::Path) {
            let _ = image::ImageReader::open(path);
        }
    "#;

    let calls = direct_decoder_calls(source);

    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "image::ImageReader::open");
}

#[test]
fn source_audit_ignores_comments_and_string_literals() {
    let source = r#"
        fn messages() {
            // image::load_from_memory(bytes)
            let message = "tiff::decoder::Decoder::new(cursor)";
        }
    "#;

    assert!(direct_decoder_calls(source).is_empty());
}

#[test]
fn source_audit_requires_guard_in_same_approved_function() {
    let source = r#"
        fn guarded_elsewhere(budget: Budget) {
            budget.validate(10, 10, 300).unwrap();
        }
        fn decode_standard_image(bytes: &[u8]) {
            let _ = image::ImageReader::new(std::io::Cursor::new(bytes));
        }
    "#;
    let calls = direct_decoder_calls(source);

    assert_eq!(calls.len(), 1);
    assert!(!calls[0].guards.contains("method::validate"));
}

#[test]
fn production_audit_fires_when_guard_is_removed_or_moved() {
    let removed = r#"
        fn decode_standard_image(bytes: &[u8]) {
            let _ = image::ImageReader::new(std::io::Cursor::new(bytes));
        }
    "#;
    let moved = r#"
        fn sibling(bytes: &[u8], limits: Limits) { let _ = probe_standard_image(bytes, limits, None); }
        fn decode_standard_image(bytes: &[u8]) {
            let _ = image::ImageReader::new(std::io::Cursor::new(bytes));
        }
    "#;
    let moved_after_allocation = r#"
        fn decode_standard_image(bytes: &[u8], limits: Limits) {
            let _ = image::load_from_memory(bytes);
            let _ = probe_standard_image(bytes, limits, None);
        }
    "#;
    let guarded = r#"
        fn decode_standard_image(bytes: &[u8], limits: Limits) {
            let _ = probe_standard_image(bytes, limits, None);
            let _ = image::ImageReader::new(std::io::Cursor::new(bytes));
        }
    "#;

    assert_eq!(decoder_audit_violations("extraction/image_decode.rs", removed).len(), 1);
    assert_eq!(decoder_audit_violations("extraction/image_decode.rs", moved).len(), 1);
    assert_eq!(
        decoder_audit_violations("extraction/image_decode.rs", moved_after_allocation).len(),
        1
    );
    assert!(decoder_audit_violations("extraction/image_decode.rs", guarded).is_empty());
}

const AVC_AUDIT_DECODER: &str = "let _ = AvcDecoder::new(work, storage, units, rbsp);";
const AVC_AUDIT_GUARD: &str = "DecodeBudget::from_security_limits(limits).validate(width, height, encoded_bytes)?;";

fn avc_audit(body: &str) -> Vec<String> {
    let source = format!(
        r#"
            use rust_h264::decoder::ProgressiveIdrDecoder as AvcDecoder;
            use crate::extraction::image_decode::ImageDecodeBudget as DecodeBudget;
            fn decode_picture() {{ {body} }}
        "#
    );
    decoder_audit_violations("extraction/heif/avc.rs", &source)
}

#[test]
fn avc_audit_requires_the_decode_budget_before_progressive_decoder_construction() {
    let decoder = AVC_AUDIT_DECODER;
    let guard = AVC_AUDIT_GUARD;
    assert!(avc_audit(&format!("{guard} {decoder}")).is_empty());
    assert_eq!(avc_audit(decoder).len(), 1);
    assert_eq!(avc_audit(&format!("{decoder} {guard}")).len(), 1);
    assert_eq!(
        avc_audit(&format!("other.validate(width, height, encoded_bytes)?; {decoder}")).len(),
        1
    );
    let ignored = guard.replace(")?;", ");");
    assert_eq!(avc_audit(&format!("{ignored} {decoder}")).len(), 1);
}

#[test]
fn avc_audit_requires_validation_on_the_path_that_constructs_the_decoder() {
    let guard = AVC_AUDIT_GUARD;
    let decoder = AVC_AUDIT_DECODER;
    for (name, body) in [
        ("guard in earlier branch", format!("if enabled {{ {guard} }} {decoder}")),
        (
            "guard in sibling branch",
            format!("if enabled {{ {guard} }} else {{ {decoder} }}"),
        ),
        (
            "guard in match arm",
            format!("match enabled {{ true => {{ {guard} }}, false => {{ {decoder} }} }}"),
        ),
        (
            "guard on short-circuit RHS",
            format!("let _ = enabled && {{ {guard} true }}; {decoder}"),
        ),
        (
            "guard in optional loop",
            format!("while enabled {{ {guard} break; }} {decoder}"),
        ),
        (
            "guard in deferred closure",
            format!("let _check = || {{ {guard} Ok(()) }}; {decoder}"),
        ),
        (
            "guard in let-else exit",
            format!("let Some(_) = value else {{ {guard} return Ok(()); }}; {decoder}"),
        ),
    ] {
        assert_eq!(avc_audit(&body).len(), 1, "{name}");
    }
    for body in [
        format!("if enabled {{ {guard} {decoder} }} else {{ {guard} {decoder} }}"),
        format!("match enabled {{ true => {{ {guard} {decoder} }}, false => {{ {guard} {decoder} }} }}"),
        format!("{guard} if enabled {{ {decoder} }} else {{ {decoder} }}"),
        format!("let _ = enabled || {{ {guard} {decoder} true }};"),
        format!("{{ {guard} }} {decoder}"),
    ] {
        assert!(avc_audit(&body).is_empty());
    }
}

fn rust_sources(root: &Path, files: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(root).expect("read source directory") {
        let path = entry.expect("read source entry").path();
        if path.is_dir() {
            rust_sources(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

type UseAliases = BTreeMap<String, Vec<String>>;

fn collect_use_aliases(tree: &syn::UseTree, prefix: &mut Vec<String>, aliases: &mut UseAliases) {
    match tree {
        syn::UseTree::Path(path) => {
            prefix.push(path.ident.to_string());
            collect_use_aliases(&path.tree, prefix, aliases);
            prefix.pop();
        }
        syn::UseTree::Name(name) => {
            let mut full_path = prefix.clone();
            full_path.push(name.ident.to_string());
            aliases
                .entry(name.ident.to_string())
                .or_default()
                .push(full_path.join("::"));
        }
        syn::UseTree::Rename(rename) => {
            let mut full_path = prefix.clone();
            full_path.push(rename.ident.to_string());
            aliases
                .entry(rename.rename.to_string())
                .or_default()
                .push(full_path.join("::"));
        }
        syn::UseTree::Group(group) => {
            for item in &group.items {
                collect_use_aliases(item, prefix, aliases);
            }
        }
        syn::UseTree::Glob(_) => {}
    }
}

fn resolved_paths(path: &syn::Path, aliases: &UseAliases) -> Vec<String> {
    let mut segments = path.segments.iter().map(|segment| segment.ident.to_string());
    let Some(first) = segments.next() else {
        return Vec::new();
    };
    let suffix: Vec<_> = segments.collect();
    let Some(prefixes) = aliases.get(&first) else {
        return vec![std::iter::once(first).chain(suffix).collect::<Vec<_>>().join("::")];
    };
    prefixes
        .iter()
        .map(|prefix| {
            std::iter::once(prefix.clone())
                .chain(suffix.clone())
                .collect::<Vec<_>>()
                .join("::")
        })
        .collect()
}

fn is_direct_decoder_path(path: &str) -> bool {
    matches!(
        path,
        "image::open"
            | "image::load_from_memory"
            | "image::load_from_memory_with_format"
            | "image::ImageReader::new"
            | "image::ImageReader::with_format"
            | "image::ImageReader::open"
            | "hayro_jbig2::File::new"
            | "hayro_jpeg2000::Image::new"
            | "tiff::decoder::Decoder::new"
            | "sceptre::Image::from_bytes"
            | "heifer::decode_rgba8"
            | "heifer::decode_srgb_rgba8"
            | "rust_h264::decoder::Decoder::new"
            | "rust_h264::decoder::ProgressiveIdrDecoder::new"
    ) || (path.starts_with("image::codecs::")
        && (path.ends_with("Decoder::new") || path.ends_with("Decoder::new_without_file_header")))
}

/// A module that only test builds compile: named `tests`, or gated by `cfg(test)` or
/// `cfg(all(test, ..))`. `any(test, ..)` and `not(test)` also compile outside tests.
fn is_test_only_module(item: &syn::ItemMod) -> bool {
    fn only_in_tests(meta: &syn::Meta) -> bool {
        match meta {
            syn::Meta::Path(path) => path.is_ident("test"),
            syn::Meta::List(list) if list.path.is_ident("all") => list
                .parse_args_with(syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
                .is_ok_and(|inner| inner.iter().any(only_in_tests)),
            _ => false,
        }
    }
    item.ident == "tests"
        || item.attrs.iter().any(|attr| {
            attr.path().is_ident("cfg") && attr.parse_args::<syn::Meta>().is_ok_and(|meta| only_in_tests(&meta))
        })
}

struct UseAliasVisitor {
    aliases: UseAliases,
}

impl<'ast> syn::visit::Visit<'ast> for UseAliasVisitor {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !is_test_only_module(item) {
            syn::visit::visit_item_mod(self, item);
        }
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        collect_use_aliases(&item.tree, &mut Vec::new(), &mut self.aliases);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DecoderCall {
    function: String,
    path: String,
    guards: std::collections::BTreeSet<String>,
}

struct DecoderCallVisitor<'a> {
    aliases: &'a UseAliases,
    current_function: Option<String>,
    calls: Vec<DecoderCall>,
    current_guards: std::collections::BTreeSet<String>,
    decoder_handles: std::collections::BTreeSet<String>,
}

impl DecoderCallVisitor<'_> {
    /// Check calls within one path without giving its guards to sibling paths or later statements.
    fn with_local_guards(&mut self, visit: impl FnOnce(&mut Self)) {
        let inherited = self.current_guards.clone();
        visit(self);
        self.current_guards = inherited;
    }
}

impl<'ast> syn::visit::Visit<'ast> for DecoderCallVisitor<'_> {
    fn visit_expr(&mut self, expression: &'ast syn::Expr) {
        match expression {
            syn::Expr::If(condition) => {
                self.visit_expr(&condition.cond);
                self.with_local_guards(|visitor| visitor.visit_block(&condition.then_branch));
                if let Some((_, otherwise)) = &condition.else_branch {
                    self.with_local_guards(|visitor| visitor.visit_expr(otherwise));
                }
            }
            syn::Expr::Match(selection) => {
                self.visit_expr(&selection.expr);
                for arm in &selection.arms {
                    self.with_local_guards(|visitor| visitor.visit_arm(arm));
                }
            }
            syn::Expr::Binary(binary) if matches!(binary.op, syn::BinOp::And(_) | syn::BinOp::Or(_)) => {
                self.visit_expr(&binary.left);
                self.with_local_guards(|visitor| visitor.visit_expr(&binary.right));
            }
            syn::Expr::While(_)
            | syn::Expr::ForLoop(_)
            | syn::Expr::Loop(_)
            | syn::Expr::Closure(_)
            | syn::Expr::Async(_)
            | syn::Expr::TryBlock(_) => {
                self.with_local_guards(|visitor| syn::visit::visit_expr(visitor, expression));
            }
            _ => syn::visit::visit_expr(self, expression),
        }
    }

    fn visit_local_init(&mut self, init: &'ast syn::LocalInit) {
        self.visit_expr(&init.expr);
        if let Some((_, diverge)) = &init.diverge {
            self.with_local_guards(|visitor| visitor.visit_expr(diverge));
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !is_test_only_module(item) {
            syn::visit::visit_item_mod(self, item);
        }
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(function) = call.func.as_ref() {
            for path in resolved_paths(&function.path, self.aliases) {
                if let Some(current) = &self.current_function {
                    self.current_guards.insert(path.clone());
                    if is_direct_decoder_path(&path) {
                        self.calls.push(DecoderCall {
                            function: current.clone(),
                            path,
                            guards: self.current_guards.clone(),
                        });
                    }
                }
            }
        }
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_expr_try(&mut self, expression: &'ast syn::ExprTry) {
        syn::visit::visit_expr_try(self, expression);
        if self.current_function.is_some()
            && let syn::Expr::MethodCall(validation) = expression.expr.as_ref()
            && validation.method == "validate"
            && let syn::Expr::Call(budget) = validation.receiver.as_ref()
            && let syn::Expr::Path(constructor) = budget.func.as_ref()
            && resolved_paths(&constructor.path, self.aliases)
                .iter()
                .any(|path| path == "crate::extraction::image_decode::ImageDecodeBudget::from_security_limits")
        {
            self.current_guards.insert("ImageDecodeBudget::validate?".to_owned());
        }
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        let decodes_tracked_decoder = matches!(call.method.to_string().as_str(), "decode" | "read_image")
            && matches!(call.receiver.as_ref(), syn::Expr::Path(path) if path.path.get_ident().is_some_and(|ident| self.decoder_handles.contains(&ident.to_string())));
        if decodes_tracked_decoder && let Some(current) = &self.current_function {
            self.calls.push(DecoderCall {
                function: current.clone(),
                path: format!("decoder::{}", call.method),
                guards: self.current_guards.clone(),
            });
        }
        if self.current_function.is_some() {
            self.current_guards.insert(format!("method::{}", call.method));
        }
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        if let syn::Pat::Ident(binding) = &local.pat
            && local
                .init
                .as_ref()
                .is_some_and(|init| expression_contains_direct_decoder(&init.expr, self.aliases))
        {
            self.decoder_handles.insert(binding.ident.to_string());
        }
        syn::visit::visit_local(self, local);
    }

    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        let function_name = function.sig.ident.to_string();
        let previous = self.current_function.replace(function_name.clone());
        let previous_guards = std::mem::take(&mut self.current_guards);
        let previous_decoder_handles = std::mem::take(&mut self.decoder_handles);
        syn::visit::visit_block(self, &function.block);
        self.current_guards = previous_guards;
        self.decoder_handles = previous_decoder_handles;
        self.current_function = previous;
    }

    fn visit_impl_item_fn(&mut self, function: &'ast syn::ImplItemFn) {
        let function_name = function.sig.ident.to_string();
        let previous = self.current_function.replace(function_name.clone());
        let previous_guards = std::mem::take(&mut self.current_guards);
        let previous_decoder_handles = std::mem::take(&mut self.decoder_handles);
        syn::visit::visit_block(self, &function.block);
        self.current_guards = previous_guards;
        self.decoder_handles = previous_decoder_handles;
        self.current_function = previous;
    }
}

fn expression_contains_direct_decoder(expression: &syn::Expr, aliases: &UseAliases) -> bool {
    struct DecoderFinder<'a> {
        aliases: &'a UseAliases,
        found: bool,
    }
    impl<'ast> syn::visit::Visit<'ast> for DecoderFinder<'_> {
        fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
            if let syn::Expr::Path(function) = call.func.as_ref() {
                self.found |= resolved_paths(&function.path, self.aliases)
                    .iter()
                    .any(|path| is_direct_decoder_path(path));
            }
            syn::visit::visit_expr_call(self, call);
        }
    }
    use syn::visit::Visit;
    let mut finder = DecoderFinder { aliases, found: false };
    finder.visit_expr(expression);
    finder.found
}

fn direct_decoder_calls(source: &str) -> Vec<DecoderCall> {
    use syn::visit::Visit;

    let syntax = syn::parse_file(source).expect("Rust source must parse");
    let mut alias_visitor = UseAliasVisitor {
        aliases: BTreeMap::new(),
    };
    alias_visitor.visit_file(&syntax);
    let mut visitor = DecoderCallVisitor {
        aliases: &alias_visitor.aliases,
        current_function: None,
        calls: Vec::new(),
        current_guards: std::collections::BTreeSet::new(),
        decoder_handles: std::collections::BTreeSet::new(),
    };
    visitor.visit_file(&syntax);
    visitor.calls
}

#[test]
fn direct_image_decode_api_calls_are_audited() {
    let test_only_sources = [
        "extraction/doc/test_images.rs",
        "paddle_ocr/ruled_punctuation/interior_span_replay.rs",
        "paddle_ocr/tract_parity.rs",
    ];
    let source_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_sources(&source_root, &mut files);
    let mut violations = BTreeMap::new();
    for path in files {
        let relative = path
            .strip_prefix(&source_root)
            .expect("source path under root")
            .to_string_lossy()
            .replace('\\', "/");
        if test_only_sources.contains(&relative.as_str()) || is_test_submodule(&relative) {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("read Rust source");
        let file_violations = decoder_audit_violations(&relative, &source);
        if !file_violations.is_empty() {
            violations.insert(relative, file_violations);
        }
    }
    assert_eq!(
        violations,
        BTreeMap::new(),
        "direct image decoder calls must live in an audited wrapper"
    );
}

/// A file that is only ever compiled as a `#[cfg(test)] mod tests;` submodule.
///
/// The audit walks source files, not modules, so it cannot see the `#[cfg(test)]` that gates
/// them. While a test module lived inline in its parent file the surrounding `cfg` kept it out
/// of scope; the GH#1567 paydown moved 18 such modules into sibling `tests.rs` files, and each
/// one then read as production code calling a decoder unguarded. Keyed on the convention rather
/// than on a path list, so the next split does not reopen this. ~keep
fn is_test_submodule(relative: &str) -> bool {
    let mut parts = relative.split('/');
    let name = parts.next_back().unwrap_or(relative);
    name == "tests.rs" || name.ends_with("_tests.rs") || parts.any(|dir| dir == "tests" || dir.ends_with("_tests"))
}

fn decoder_audit_violations(relative: &str, source: &str) -> Vec<String> {
    direct_decoder_calls(source)
        .into_iter()
        .filter_map(|call| {
            let approved = approved_decoder_guard(relative, &call.function, &call.path)
                .is_some_and(|guard| guard == "header-only" || call.guards.contains(guard));
            (!approved).then(|| format!("{}: {} (guards: {:?})", call.function, call.path, call.guards))
        })
        .collect()
}

fn approved_decoder_guard(relative: &str, function: &str, path: &str) -> Option<&'static str> {
    match (relative, function, path) {
        ("extraction/image_decode.rs", "probe_standard_image", _)
        | ("extraction/image_decode.rs", "probe_standard_image_with_decoder_budget", _) => Some("method::validate"),
        ("extraction/image_decode.rs", "decode", _) => Some("image_decode_limits"),
        ("extraction/image_decode.rs", "decode_standard_image", _)
        | ("extraction/image_decode.rs", "decode_standard_rgb8", _)
        | ("extraction/image_decode.rs", "decode_standard_luma8_with_security_limits", _)
        | ("extraction/image_decode.rs", "decode_standard_rgb8_within_pixels", _) => Some("probe_standard_image"),
        ("core/mime.rs", "bounded_netpbm_header", "image::codecs::pnm::PnmDecoder::new") => Some("header-only"),
        ("extraction/image_decode.rs", "standard_image_is_single_frame", _) => Some("header-only"),
        ("extractors/image_tiff_frames.rs", "frame_dimensions", _) => Some("header-only"),
        ("extraction/image.rs", "decode_jp2_to_rgb_with_security_limits", "hayro_jpeg2000::Image::new")
        | (
            "extraction/image.rs",
            "read_jbig2_header" | "decode_jbig2_to_gray_with_security_limits",
            "hayro_jbig2::File::new",
        ) => Some("validate_encoded_image_input"),
        ("extraction/image.rs", "decode_jp2_to_rgb_with_security_limits", "decoder::decode")
        | ("extraction/image.rs", "decode_jbig2_to_gray_with_security_limits", "decoder::decode") => {
            Some("method::validate")
        }
        ("extraction/image.rs", "extract_image_metadata_with_security_limits", _)
        | ("extraction/image.rs", "extract_image_metadata_for_processing", _) => Some("method::validate"),
        ("extraction/heif.rs", "decode_heic_to_png", "heifer::decode_srgb_rgba8") => {
            Some("validate_heif_decode_budget")
        }
        ("extraction/heif/avc.rs", "decode_picture", "rust_h264::decoder::ProgressiveIdrDecoder::new") => {
            Some("ImageDecodeBudget::validate?")
        }
        ("core/image_encode.rs", "decode_heic", "heifer::decode_srgb_rgba8") => Some("validate_heic_decode_budget"),
        ("ocr/tesseract_wasm_backend.rs", "decode_wasm_ocr_image", "image::ImageReader::new") => {
            Some("wasm_ocr_decode_limits")
        }
        ("ocr/tesseract_wasm_backend.rs", "decode_wasm_ocr_image", "image::ImageReader::with_format")
        | ("ocr/tesseract_wasm_backend.rs", "decode_wasm_ocr_image", "decoder::decode") => {
            Some("validate_wasm_ocr_dimensions")
        }
        _ => None,
    }
}

#[cfg(feature = "image-encode")]
#[test]
fn flatten_alpha_picks_the_background_that_contrasts_with_the_ink() {
    for (ink, background) in [(0u8, 255u8), (128, 255), (240, 0)] {
        let shaped = image::DynamicImage::ImageLumaA8(image::GrayAlphaImage::from_fn(2, 1, |x, _| {
            image::LumaA([ink, if x == 0 { 255 } else { 0 }])
        }));
        let flattened = super::flatten_alpha(&shaped).expect("transparent pixels are flattened");
        assert_eq!(flattened.color(), image::ColorType::L8);
        assert_eq!(flattened.into_luma8().into_raw(), [ink, background]);
    }
    let opaque = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 1, image::Rgba([0, 0, 0, 255])));
    assert!(super::flatten_alpha(&opaque).is_none());
}

/// 10x10 with an opaque white 6x6 interior and opaque black marks in a transparent margin, as a
/// notebook plot whose tick labels sit outside its white axes. The light interior dominates the
/// image's mean ink, but the dark marks are what a reader needs.
#[cfg(feature = "image-encode")]
fn dark_marks_in_transparent_margin() -> image::RgbaImage {
    let mut plot = image::RgbaImage::from_pixel(10, 10, image::Rgba([0, 0, 0, 0]));
    for y in 2..8 {
        for x in 2..8 {
            plot.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
        }
    }
    for (x, y) in [(0, 0), (0, 2), (0, 4), (0, 6), (9, 1), (9, 3), (9, 5), (9, 7)] {
        plot.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
    }
    plot
}

#[cfg(feature = "image-encode")]
#[test]
fn flatten_alpha_keeps_dark_marks_in_a_transparent_margin_on_white() {
    let plot = image::DynamicImage::ImageRgba8(dark_marks_in_transparent_margin());
    let flattened = super::flatten_alpha(&plot)
        .expect("transparent pixels are flattened")
        .into_rgb8();
    assert_eq!(flattened.get_pixel(0, 0).0, [0, 0, 0], "the dark mark is kept");
    assert_eq!(
        flattened.get_pixel(1, 0).0,
        [255, 255, 255],
        "the margin is white, not black"
    );
    assert_eq!(
        flattened.get_pixel(5, 5).0,
        [255, 255, 255],
        "the opaque interior is unchanged"
    );
}

/// Black glyphs inside a one-pixel opaque white halo, on a transparent canvas: the halo is all that
/// borders the transparency, but the glyph is what a reader needs, and it vanishes on black.
#[cfg(feature = "image-encode")]
#[test]
fn flatten_alpha_keeps_a_dark_glyph_inside_a_light_halo_on_white() {
    let mut title = image::RgbaImage::from_pixel(20, 10, image::Rgba([0, 0, 0, 0]));
    for y in 2..8 {
        for x in 4..16 {
            title.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
        }
    }
    for y in 3..7 {
        for x in 5..15 {
            title.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
        }
    }
    let flattened = super::flatten_alpha(&image::DynamicImage::ImageRgba8(title))
        .expect("transparent pixels are flattened")
        .into_rgb8();
    assert_eq!(flattened.get_pixel(0, 0).0, [255, 255, 255], "the canvas is white");
    assert_eq!(flattened.get_pixel(9, 4).0, [0, 0, 0], "the glyph is kept");
}

/// A few dark labels far from a large light interior are under 1% of the visible pixels and a small
/// share of what borders the transparency, yet they are the text of the image.
#[cfg(feature = "image-encode")]
#[test]
fn flatten_alpha_keeps_sparse_dark_labels_around_a_large_light_interior_on_white() {
    let mut plot = image::RgbaImage::from_pixel(100, 100, image::Rgba([0, 0, 0, 0]));
    for y in 10..90 {
        for x in 10..90 {
            plot.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
        }
    }
    for y in 0..20 {
        plot.put_pixel(0, y * 5, image::Rgba([0, 0, 0, 255]));
    }
    let flattened = super::flatten_alpha(&image::DynamicImage::ImageRgba8(plot))
        .expect("transparent pixels are flattened")
        .into_rgb8();
    assert_eq!(flattened.get_pixel(0, 0).0, [0, 0, 0], "the label is kept");
    assert_eq!(flattened.get_pixel(1, 0).0, [255, 255, 255], "the margin is white");
}

/// One dark pixel among 900 light ones is not a reason to put the light ink on white.
#[cfg(feature = "image-encode")]
#[test]
fn flatten_alpha_puts_light_ink_with_a_stray_dark_pixel_on_black() {
    let mut glyph = image::RgbaImage::from_pixel(32, 32, image::Rgba([0, 0, 0, 0]));
    for y in 1..31 {
        for x in 1..31 {
            glyph.put_pixel(x, y, image::Rgba([250, 250, 250, 255]));
        }
    }
    glyph.put_pixel(15, 15, image::Rgba([0, 0, 0, 255]));
    let flattened = super::flatten_alpha(&image::DynamicImage::ImageRgba8(glyph))
        .expect("transparent pixels are flattened")
        .into_rgb8();
    assert_eq!(flattened.get_pixel(0, 0).0, [0, 0, 0], "the canvas is black");
    assert_eq!(flattened.get_pixel(5, 5).0, [250, 250, 250], "the light ink is kept");
}

/// A flat light color layer that only a faint soft mask shapes still gets the black background.
#[cfg(feature = "image-encode")]
#[test]
fn flatten_alpha_reads_light_ink_with_only_faint_alpha_on_black() {
    let faint = image::DynamicImage::ImageLumaA8(image::GrayAlphaImage::from_fn(2, 1, |x, _| {
        image::LumaA([240, if x == 0 { 100 } else { 0 }])
    }));
    let flattened = super::flatten_alpha(&faint).expect("transparent pixels are flattened");
    assert_eq!(flattened.into_luma8().into_raw(), [94, 0]);
}

/// A faint dark shadow around light ink is not dark ink to read.
#[cfg(feature = "image-encode")]
#[test]
fn flatten_alpha_ignores_a_faint_dark_shadow_around_light_ink() {
    let mut glyph = image::RgbaImage::from_pixel(32, 32, image::Rgba([0, 0, 0, 0]));
    for y in 4..28 {
        for x in 4..28 {
            glyph.put_pixel(x, y, image::Rgba([250, 250, 250, 255]));
        }
    }
    for x in 0..32 {
        glyph.put_pixel(x, 0, image::Rgba([0, 0, 0, 10]));
        glyph.put_pixel(x, 31, image::Rgba([0, 0, 0, 10]));
    }
    let flattened = super::flatten_alpha(&image::DynamicImage::ImageRgba8(glyph))
        .expect("transparent pixels are flattened")
        .into_rgb8();
    assert_eq!(flattened.get_pixel(0, 5).0, [0, 0, 0], "the canvas is black");
    assert_eq!(flattened.get_pixel(10, 10).0, [250, 250, 250], "the light ink is kept");
}

#[cfg(any(all(feature = "ocr", feature = "tokio-runtime"), pdf_ocr))]
fn flatten_alpha_for_ocr_png(image: &image::DynamicImage) -> bytes::Bytes {
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .expect("encode PNG");
    bytes::Bytes::from(png)
}

/// Issue #4868: dark labels on a transparent canvas whose hidden pixels are stored as black must
/// be composited onto white, not handed over as stored where OCR reads black on black.
#[cfg(any(all(feature = "ocr", feature = "tokio-runtime"), pdf_ocr))]
#[test]
fn flatten_alpha_for_ocr_composites_content_bearing_dark_ink_onto_white() {
    let mut content = image::RgbaImage::from_pixel(3, 1, image::Rgba([0, 0, 0, 0]));
    content.put_pixel(0, 0, image::Rgba([10, 20, 30, 255]));
    content.put_pixel(1, 0, image::Rgba([40, 50, 60, 128]));
    let data = flatten_alpha_for_ocr_png(&image::DynamicImage::ImageRgba8(content));

    let out = super::flatten_alpha_for_ocr(&data, &SecurityLimits::default());
    let flattened = image::load_from_memory(&out).expect("decode flattened PNG").into_rgb8();

    assert_eq!(flattened.get_pixel(0, 0).0, [10, 20, 30], "the dark label is kept");
    assert_eq!(
        flattened.get_pixel(1, 0).0,
        [147, 152, 157],
        "partially transparent ink is composited onto white"
    );
    assert_eq!(
        flattened.get_pixel(2, 0).0,
        [255, 255, 255],
        "hidden transparent black becomes white"
    );
}

/// A content-bearing picture with only light ink keeps its labels visible on a black background,
/// even when the transparent pixels are stored as black.
#[cfg(any(all(feature = "ocr", feature = "tokio-runtime"), pdf_ocr))]
#[test]
fn flatten_alpha_for_ocr_composites_content_bearing_light_ink_onto_black() {
    let mut content = image::RgbaImage::from_pixel(3, 1, image::Rgba([0, 0, 0, 0]));
    content.put_pixel(0, 0, image::Rgba([250, 250, 250, 255]));
    content.put_pixel(1, 0, image::Rgba([200, 220, 240, 255]));
    let data = flatten_alpha_for_ocr_png(&image::DynamicImage::ImageRgba8(content));

    let out = super::flatten_alpha_for_ocr(&data, &SecurityLimits::default());
    let flattened = image::load_from_memory(&out).expect("decode flattened PNG").into_rgb8();

    assert_eq!(
        flattened.get_pixel(0, 0).0,
        [250, 250, 250],
        "the first light label is kept"
    );
    assert_eq!(
        flattened.get_pixel(1, 0).0,
        [200, 220, 240],
        "the second light label is kept"
    );
    assert_eq!(
        flattened.get_pixel(2, 0).0,
        [0, 0, 0],
        "hidden transparent black composites onto black"
    );
}

/// Issue #4868, keeping the light labels of #4716: a content-bearing picture that also holds light
/// ink needs a midtone background, since white hides its light labels and black hides its dark ones.
#[cfg(any(all(feature = "ocr", feature = "tokio-runtime"), pdf_ocr))]
#[test]
fn flatten_alpha_for_ocr_composites_mixed_ink_onto_a_midtone() {
    let mut content = image::RgbaImage::from_pixel(3, 1, image::Rgba([0, 0, 0, 0]));
    content.put_pixel(0, 0, image::Rgba([10, 20, 30, 255]));
    content.put_pixel(1, 0, image::Rgba([250, 250, 250, 255]));
    let data = flatten_alpha_for_ocr_png(&image::DynamicImage::ImageRgba8(content));

    let out = super::flatten_alpha_for_ocr(&data, &SecurityLimits::default());
    let flattened = image::load_from_memory(&out).expect("decode flattened PNG").into_rgb8();

    assert_eq!(flattened.get_pixel(0, 0).0, [10, 20, 30], "the dark ink is kept");
    assert_eq!(flattened.get_pixel(1, 0).0, [250, 250, 250], "the light ink is kept");
    assert_eq!(
        flattened.get_pixel(2, 0).0,
        [super::MIXED_INK_BACKGROUND; 3],
        "mixed dark and light ink keeps a contrasting midtone background"
    );
}

/// Issue #5030: a plot saved with a transparent white margin around an opaque white page has its
/// white page counted as light ink. The hidden light canvas means the page is the background, not
/// light ink, so the margin composites onto white rather than a midtone that washes out labels.
#[cfg(any(all(feature = "ocr", feature = "tokio-runtime"), pdf_ocr))]
#[test]
fn flatten_alpha_for_ocr_keeps_a_transparent_white_margin_plot_on_white() {
    let mut plot = image::RgbaImage::from_pixel(3, 1, image::Rgba([255, 255, 255, 0]));
    plot.put_pixel(1, 0, image::Rgba([255, 255, 255, 255]));
    plot.put_pixel(2, 0, image::Rgba([10, 20, 30, 255]));
    let data = flatten_alpha_for_ocr_png(&image::DynamicImage::ImageRgba8(plot));

    let out = super::flatten_alpha_for_ocr(&data, &SecurityLimits::default());
    let flattened = image::load_from_memory(&out).expect("decode flattened PNG").into_rgb8();

    assert_eq!(
        flattened.get_pixel(0, 0).0,
        [255, 255, 255],
        "the transparent white margin composites onto the white page"
    );
    assert_eq!(flattened.get_pixel(1, 0).0, [255, 255, 255], "the white page is kept");
    assert_eq!(flattened.get_pixel(2, 0).0, [10, 20, 30], "the dark label is kept");
}

/// A light hidden canvas shows all the ink on white, so the picture is read once. The same picture with
/// hidden black is read on white and black too.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
#[test]
fn a_picture_on_a_light_hidden_canvas_has_no_other_read() {
    for (hidden, others) in [(255, None), (0, Some([u8::MAX, 0].as_slice()))] {
        let mut plot = image::RgbaImage::from_pixel(3, 1, image::Rgba([hidden, hidden, hidden, 0]));
        plot.put_pixel(1, 0, image::Rgba([255, 255, 255, 255]));
        plot.put_pixel(2, 0, image::Rgba([10, 20, 30, 255]));
        let data = flatten_alpha_for_ocr_png(&image::DynamicImage::ImageRgba8(plot));

        let (_, picture) = super::picture_for_ocr(&data, &SecurityLimits::default());

        assert_eq!(
            picture.map(|picture| picture.other_backgrounds),
            others,
            "hidden {hidden}"
        );
    }
}

/// Issue #4716 with a transparent white canvas: light-only multicolour ink is still the picture's
/// ink, not a white page background. Only a mixed dark-and-light picture may use the hidden light
/// canvas to pick white; light-only ink composites onto black so it stays visible to OCR.
#[cfg(any(all(feature = "ocr", feature = "tokio-runtime"), pdf_ocr))]
#[test]
fn flatten_alpha_for_ocr_composites_light_only_ink_on_a_transparent_white_canvas_onto_black() {
    let mut content = image::RgbaImage::from_pixel(3, 1, image::Rgba([255, 255, 255, 0]));
    content.put_pixel(0, 0, image::Rgba([250, 250, 250, 255]));
    content.put_pixel(1, 0, image::Rgba([200, 220, 240, 255]));
    let data = flatten_alpha_for_ocr_png(&image::DynamicImage::ImageRgba8(content));

    let out = super::flatten_alpha_for_ocr(&data, &SecurityLimits::default());
    let flattened = image::load_from_memory(&out).expect("decode flattened PNG").into_rgb8();

    assert_eq!(
        flattened.get_pixel(0, 0).0,
        [250, 250, 250],
        "the first light label is kept"
    );
    assert_eq!(
        flattened.get_pixel(1, 0).0,
        [200, 220, 240],
        "the second light label is kept"
    );
    assert_eq!(
        flattened.get_pixel(2, 0).0,
        [0, 0, 0],
        "light-only ink puts the transparent white canvas on black"
    );
}

/// A flat colour layer shaped only by its alpha still reaches OCR composited onto a background.
#[cfg(any(all(feature = "ocr", feature = "tokio-runtime"), pdf_ocr))]
#[test]
fn flatten_alpha_for_ocr_flattens_a_flat_colour_layer_shaped_by_alpha() {
    let shaped = image::GrayAlphaImage::from_fn(2, 1, |x, _| image::LumaA([0, if x == 0 { 255 } else { 0 }]));
    let data = flatten_alpha_for_ocr_png(&image::DynamicImage::ImageLumaA8(shaped));

    let out = super::flatten_alpha_for_ocr(&data, &SecurityLimits::default());
    let flattened = image::load_from_memory(&out).expect("decode flattened PNG").into_rgb8();

    assert_eq!(flattened.get_pixel(0, 0).0, [0, 0, 0]);
    assert_eq!(flattened.get_pixel(1, 0).0, [255, 255, 255]);
}

/// A transparent pixel's colour is never painted, so it does not stop a flat layer from flattening.
#[cfg(any(all(feature = "ocr", feature = "tokio-runtime"), pdf_ocr))]
#[test]
fn flatten_alpha_for_ocr_ignores_the_colour_of_transparent_pixels() {
    let mut layer = image::RgbaImage::from_pixel(2, 1, image::Rgba([240, 240, 240, 255]));
    layer.put_pixel(1, 0, image::Rgba([10, 20, 30, 0]));
    let data = flatten_alpha_for_ocr_png(&image::DynamicImage::ImageRgba8(layer));

    let out = super::flatten_alpha_for_ocr(&data, &SecurityLimits::default());
    let flattened = image::load_from_memory(&out).expect("decode flattened PNG").into_rgb8();

    assert_eq!(flattened.get_pixel(0, 0).0, [240, 240, 240]);
    assert_eq!(
        flattened.get_pixel(1, 0).0,
        [0, 0, 0],
        "light ink is composited onto black"
    );
}

/// A faint dark shadow around light ink is below the visibility bar, so OCR still flattens the
/// glyph onto black as [`flatten_alpha`] does.
#[cfg(any(all(feature = "ocr", feature = "tokio-runtime"), pdf_ocr))]
#[test]
fn flatten_alpha_for_ocr_ignores_a_faint_dark_shadow_around_light_ink() {
    let mut glyph = image::RgbaImage::from_pixel(32, 32, image::Rgba([0, 0, 0, 0]));
    for y in 4..28 {
        for x in 4..28 {
            glyph.put_pixel(x, y, image::Rgba([250, 250, 250, 255]));
        }
    }
    for x in 0..32 {
        glyph.put_pixel(x, 0, image::Rgba([0, 0, 0, 10]));
        glyph.put_pixel(x, 31, image::Rgba([0, 0, 0, 10]));
    }
    let data = flatten_alpha_for_ocr_png(&image::DynamicImage::ImageRgba8(glyph));

    let out = super::flatten_alpha_for_ocr(&data, &SecurityLimits::default());
    let decoded = image::load_from_memory(&out).expect("decode flattened PNG");
    assert_eq!(
        decoded.color(),
        image::ColorType::Rgb8,
        "a faint shadow must not stop the glyph from flattening"
    );
    let flattened = decoded.into_rgb8();

    assert_eq!(flattened.get_pixel(0, 5).0, [0, 0, 0], "the canvas is black");
    assert_eq!(flattened.get_pixel(10, 10).0, [250, 250, 250], "the light ink is kept");
}

#[test]
fn source_audit_skips_only_modules_that_exist_in_test_builds_alone() {
    let call = "fn read(bytes: &[u8]) { let _ = image::load_from_memory(bytes); }";
    let wrap = |gate: &str| format!("{gate}\nmod support {{ {call} }}");
    for skipped in [
        "#[cfg(test)]",
        "#[cfg(all(test, feature = \"ocr\"))]",
        "#[cfg(all(feature = \"ocr\", test))]",
    ] {
        assert!(
            direct_decoder_calls(&wrap(skipped)).is_empty(),
            "{skipped} is test-only"
        );
    }
    for reported in [
        "",
        "#[cfg(any(test, feature = \"x\"))]",
        "#[cfg(not(test))]",
        "#[cfg(feature = \"x\")]",
        "#[cfg(all(feature = \"x\", not(test)))]",
    ] {
        assert_eq!(
            direct_decoder_calls(&wrap(reported)).len(),
            1,
            "{reported:?} compiles outside tests"
        );
    }
}

#[test]
fn a_second_tiff_directory_is_seen() {
    // Header, then a directory with no entries whose next-directory link is the last four bytes.
    let single = b"II*\0\x08\0\0\0\0\0\0\0\0\0";
    let double = b"II*\0\x08\0\0\0\0\0\x0e\0\0\0";
    assert!(!super::tiff_has_more_frames(single));
    assert!(super::tiff_has_more_frames(double));
    assert!(!super::tiff_has_more_frames(b"not a TIFF"));

    let big_single = b"II+\0\x08\0\0\0\x10\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    let big_double = b"II+\0\x08\0\0\0\x10\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x20\0\0\0\0\0\0\0";
    assert!(!super::tiff_has_more_frames(big_single));
    assert!(super::tiff_has_more_frames(big_double));
}
