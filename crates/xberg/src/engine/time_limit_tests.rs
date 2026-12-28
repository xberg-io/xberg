//! The extraction time limit while a page is rendered or read, on a clock that the test moves.
//!
//! Each test holds the slow work until its call has returned, and ends the time limit once that work has
//! begun. The result does not depend on the speed of the host. The public calls hop to a shared runtime
//! whose clock cannot be paused, so these tests run the body behind the hop.

use super::*;
use crate::core::config::{ExtractionRuntime, OcrConfig, PageConfig, RenderAdmissionDecision, RenderAdmissionHook};
use crate::core::extractor::time_limit::PARTIAL_RESULT_GRACE;
use crate::plugins::set::PluginSet;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use crate::types::ExtractedDocument;
use std::future::Future;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;
use tokio::sync::oneshot;

/// Far more than the work before the held part takes on any host.
const LIMIT: Duration = Duration::from_secs(3600);
/// Real time after which a call that does not come back fails its test. No passing run comes near it.
const SAFETY_NET: Duration = Duration::from_secs(300);

const BACKEND: &str = "held-backend";
const NATIVE: &str = "Admission is free today";
const PAGES: usize = 2;
/// The warning of a read the caller did not ask for, when the time limit cuts it.
const KEPT_PAGES: &str = "so the text layer of 2 pages is kept";
const KEPT_PAGE: &str = "so the text layer of 1 pages is kept";
/// The warning of an extraction that the time limit cuts without that read.
const FINISHED_PAGES: &str = "returned the pages it finished";
/// Half a letter page.
const WIDTH: usize = 306;
const HEIGHT: usize = 396;
/// Ordinary prose under the first line, so that the document does not read as an empty text layer.
const BODY: [&str; 3] = [
    "The museum opens at nine and closes at five on every day of the week.",
    "Members of the public are welcome to visit all the rooms on each floor.",
    "A guide meets each group at the main door and leads it through the halls.",
];

/// A picture of a page as hex: twenty rows of hollow glyph-sized boxes, twenty-six to a row.
fn scan() -> String {
    let mut hex = String::new();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let (column, row) = (x.wrapping_sub(20), y.wrapping_sub(80));
            let inside = column < 260 && row < 260 && column % 10 < 6 && row % 13 < 9;
            let edge = column % 10 == 0 || column % 10 == 5 || row % 13 == 0 || row % 13 == 8;
            hex += if inside && edge { "00" } else { "ff" };
        }
    }
    hex += ">";
    hex
}

/// `lines` as native text in render mode `mode`: 0 paints the text, 3 makes it a hidden layer.
fn text(lines: &[&str], mode: u8) -> String {
    let lines: String = lines.iter().map(|line| format!("({line}) Tj 0 -8 Td\n")).collect();
    format!("BT {mode} Tr /F1 6 Tf 20 380 Td\n{lines}ET\n")
}

/// The picture of [`scan`] over the page, and then `text`.
fn over_scan(text: &str) -> String {
    format!("q {WIDTH} 0 0 {HEIGHT} 0 0 cm /Im0 Do Q\n{text}")
}

/// A file with one page for each of `pages`, which are content streams.
fn document(pages: &[String]) -> Vec<u8> {
    let picture = scan();
    let kids: String = (0..pages.len()).map(|page| format!("{} 0 R ", 5 + 2 * page)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        format!(
            "<< /Type /XObject /Subtype /Image /Width {WIDTH} /Height {HEIGHT} /ColorSpace /DeviceGray /BitsPerComponent 8 \
             /Filter /ASCIIHexDecode /Length {} >>\nstream\n{picture}\nendstream",
            picture.len()
        ),
    ];
    for (page, content) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {WIDTH} {HEIGHT}] \
             /Resources << /Font << /F1 3 0 R >> /XObject << /Im0 4 0 R >> >> /Contents {} 0 R >>",
            6 + 2 * page
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    }
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    let size = offsets.len() + 1;
    bytes.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    bytes
}

/// `PAGES` pages over the picture of [`scan`]. The structure checks leave a page with `NATIVE` and `BODY`
/// to its text layer, and send a page that holds `NATIVE` alone. The first `short` pages are of that kind.
fn pages_over_scans(short: usize, mode: u8) -> Vec<u8> {
    let full = [&[NATIVE][..], &BODY].concat();
    let pages: Vec<String> = (0..PAGES)
        .map(|page| over_scan(&text(if page < short { &[NATIVE] } else { &full }, mode)))
        .collect();
    document(&pages)
}

/// One scan whose hidden layer holds words of one symbol, of ten lengths, so that it holds no text.
fn symbol_layer_page() -> Vec<u8> {
    let words: Vec<String> = (1..=10).map(|length| "?".repeat(length)).collect();
    document(&[over_scan(&text(&[words.join(" ").as_str(); 6], 3))])
}

/// Runs `call` on a runtime of one thread, whose clock a test can move, with the stack that the shared
/// runtime gives an extraction. A call that does not come back within [`SAFETY_NET`] fails the test.
fn run<T: Send>(call: impl Future<Output = T> + Send) -> T {
    let (expired, net) = oneshot::channel::<()>();
    let (returned, wait) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        if wait.recv_timeout(SAFETY_NET) == Err(mpsc::RecvTimeoutError::Timeout) {
            let _ = expired.send(());
        }
    });
    std::thread::scope(|scope| {
        let worker = move || {
            let _returned = returned;
            let _clock = crate::core::clock::follow_timers();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                // The threads of the blocking pool end with the runtime, so each follows the timers to its end. ~keep
                .on_thread_start(|| std::mem::forget(crate::core::clock::follow_timers()))
                .build()
                .unwrap();
            runtime.block_on(async {
                tokio::select! {
                    biased;
                    outcome = call => outcome,
                    Ok(()) = net => panic!("the call did not return within {SAFETY_NET:?} after the time limit ended"),
                }
            })
        };
        let thread = std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn_scoped(scope, worker)
            .unwrap();
        thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// Moves the clock by `time` and lets it run on, so that work on other threads does not hurry it.
async fn pass(time: Duration) {
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}

/// Where the clock stands after the held work has begun.
#[derive(Clone, Copy, Debug)]
enum End {
    /// The time that the read may take is over, and the time limit is not. The read must give up here, to leave
    /// the work after it as much time as the work before it took: a quarter of the limit.
    Read,
    /// The time limit is over, and its grace is not.
    Limit,
    /// The time limit and its grace are over in one step, so every timer of the call is due.
    Grace,
}

/// Awaits `call`, and moves the clock to `end` once `started` tells that the held work has begun.
async fn end_the_limit_when<T>(end: End, started: oneshot::Receiver<()>, call: impl Future<Output = T>) -> T {
    let end_limit = async {
        // The call is polled first, and a batch then spawns a task for its input. After one yield that task has
        // run up to its first wait, which comes after the start of the limit. ~keep
        tokio::task::yield_now().await;
        if matches!(end, End::Read) {
            pass(LIMIT / 4).await;
        }
        if started.await.is_ok() {
            pass(match end {
                End::Read => LIMIT * 5 / 8,
                End::Limit => LIMIT + PARTIAL_RESULT_GRACE / 2,
                End::Grace => LIMIT + 2 * PARTIAL_RESULT_GRACE,
            })
            .await;
        }
        std::future::pending::<()>().await;
    };
    tokio::select! {
        biased;
        outcome = call => outcome,
        () = end_limit => unreachable!("it never ends"),
    }
}

/// A render that is held until this is dropped.
struct HeldRender {
    started: Option<oneshot::Receiver<()>>,
    entered: Arc<AtomicBool>,
    overran: Arc<AtomicBool>,
    _release: mpsc::Sender<()>,
}

impl HeldRender {
    fn new() -> (RenderAdmissionHook, Self) {
        let (start, started) = oneshot::channel();
        let (release, held) = mpsc::channel::<()>();
        let (start, held) = (Mutex::new(Some(start)), Mutex::new(held));
        let (entered, overran) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (hook_entered, hook_overran) = (Arc::clone(&entered), Arc::clone(&overran));
        let hook = RenderAdmissionHook::new(move |_| {
            hook_entered.store(true, Ordering::SeqCst);
            if let Some(start) = start.lock().unwrap().take() {
                let _ = start.send(());
            }
            // The stop is for a product that waits for the render: its test then fails and does not hang.
            if held.lock().unwrap().recv_timeout(SAFETY_NET) == Err(mpsc::RecvTimeoutError::Timeout) {
                hook_overran.store(true, Ordering::SeqCst);
            }
            RenderAdmissionDecision::Admit
        });
        let held = Self {
            started: Some(started),
            entered,
            overran,
            _release: release,
        };
        (hook, held)
    }

    fn assert_the_call_did_not_wait_for_it(&self) {
        assert!(self.entered.load(Ordering::SeqCst), "the page was never rendered");
        assert!(
            !self.overran.load(Ordering::SeqCst),
            "the call waited for the held render"
        );
    }
}

fn held_render_config(hook: RenderAdmissionHook) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        ocr: None,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        extraction_timeout_secs: LIMIT.as_secs(),
        runtime: ExtractionRuntime {
            render_admission_hook: Some(hook),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn assert_the_symbol_layer_is_kept(end: End, result: &ExtractionResult) {
    assert!(result.errors.is_empty(), "{end:?}: {:?}", result.errors);
    let document = &result.results[0];
    assert!(!document.content.trim().is_empty(), "the text layer was lost");
    assert!(
        !document.content.chars().any(char::is_alphanumeric),
        "{}",
        document.content
    );
    let warnings = timeout_warnings(result);
    let gave_up = warnings.iter().any(|warning| warning.contains(KEPT_PAGE));
    assert!(
        match end {
            End::Read => gave_up,
            End::Limit | End::Grace => !warnings.is_empty(),
        },
        "{end:?}: {:?}",
        document.processing_warnings
    );
}

/// A render that runs on past the time limit and its grace leaves both time limits due.
#[test]
fn a_render_slower_than_the_time_limit_returns_the_text_layer() {
    for end in [End::Read, End::Grace] {
        let (hook, mut render) = HeldRender::new();
        let config = held_render_config(hook);
        let engine = Engine::builder().build();
        let input = ExtractInput::from_bytes(symbol_layer_page(), "application/pdf", None);
        let call = engine.extract_on_current_stack(input, &config);

        let result = run(end_the_limit_when(end, render.started.take().unwrap(), call));

        render.assert_the_call_did_not_wait_for_it();
        assert_the_symbol_layer_is_kept(end, &result.expect("the time limit is not an error"));
    }
}

/// The batch entry point has its own timer around each input, which ends with the grace. The text layer
/// must come back before it.
#[test]
fn a_render_slower_than_the_time_limit_returns_the_text_layer_from_a_batch() {
    for end in [End::Read, End::Limit] {
        let (hook, mut render) = HeldRender::new();
        let config = held_render_config(hook);
        let engine = Engine::builder().build();
        let inputs = vec![ExtractInput::from_bytes(symbol_layer_page(), "application/pdf", None)];
        let call = extract_impl::extract_batch(&engine.inner, inputs, &config);

        let result = run(end_the_limit_when(end, render.started.take().unwrap(), call));

        render.assert_the_call_did_not_wait_for_it();
        assert_the_symbol_layer_is_kept(end, &result.expect("the batch runs"));
    }
}

/// Signals its first read and never returns from it.
struct Held(Mutex<Option<oneshot::Sender<()>>>);

impl Plugin for Held {
    fn name(&self) -> &str {
        BACKEND
    }
}

#[async_trait::async_trait]
impl OcrBackend for Held {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
        if let Some(start) = self.0.lock().unwrap().take() {
            let _ = start.send(());
        }
        std::future::pending().await
    }
}

fn backend_config(limit: Duration, backend: Arc<dyn OcrBackend>) -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            ..Default::default()
        }),
        use_cache: false,
        extraction_timeout_secs: limit.as_secs(),
        ..Default::default()
    }
    .with_plugin_set(PluginSet::with_only_ocr_backend(backend))
}

/// Extracts `pdf` with a time limit that ends while the backend holds its first read.
fn extract_past_the_limit(pdf: Vec<u8>) -> ExtractionResult {
    let (start, started) = oneshot::channel();
    let start = Arc::new(Held(Mutex::new(Some(start))));
    let config = backend_config(LIMIT, start.clone());
    let engine = Engine::builder().build();
    let input = ExtractInput::from_bytes(pdf, "application/pdf", None);
    let call = engine.extract_on_current_stack(input, &config);

    let result = run(end_the_limit_when(End::Grace, started, call));

    assert!(start.0.lock().unwrap().is_none(), "no page went to OCR: {result:?}");
    let result = result.expect("the time limit is not an error for the native text");
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    result
}

/// The messages of the time-limit warnings.
fn timeout_warnings(result: &ExtractionResult) -> Vec<&str> {
    result.results[0]
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "timeout")
        .map(|warning| warning.message.as_ref())
        .collect()
}

#[test]
fn reads_that_do_not_fit_in_the_time_limit_leave_the_native_text() {
    let result = extract_past_the_limit(pages_over_scans(0, 0));
    let warnings = timeout_warnings(&result);
    assert!(
        warnings.iter().any(|warning| warning.contains(KEPT_PAGES)),
        "the pages are sent to OCR and the limit cuts the read: {warnings:?}"
    );
    assert_eq!(result.results[0].content.matches(NATIVE).count(), PAGES);
}

/// The hidden-layer probe does not run with this backend, so it replaces no layer: the pages still go to it.
#[test]
fn a_hidden_layer_over_a_scan_that_the_probe_does_not_read_still_goes_to_ocr() {
    let result = extract_past_the_limit(pages_over_scans(0, 3));
    let warnings = timeout_warnings(&result);
    assert!(
        warnings.iter().any(|warning| warning.contains(KEPT_PAGES)),
        "the pages are sent to OCR: {warnings:?}"
    );
}

#[test]
fn a_page_the_structure_checks_send_keeps_the_time_limit() {
    let result = extract_past_the_limit(pages_over_scans(1, 0));
    let warnings = timeout_warnings(&result);
    assert!(
        warnings.iter().any(|warning| warning.contains(FINISHED_PAGES))
            && !warnings.iter().any(|warning| warning.contains(KEPT_PAGES)),
        "the time limit acts as it does without the new read: {warnings:?}"
    );
}

#[cfg(feature = "api")]
mod optional_checks {
    use super::*;

    const UNCHECKED_PAGES: usize = 60;
    const READ_TEXT: &str = "Read from the picture";
    const MINUTE: Duration = Duration::from_secs(60);
    /// The job ends before the limit of its document and is past its half, so no optional check begins.
    const JOB: Duration = Duration::from_secs(100 * 60);
    const JOB_USED: Duration = Duration::from_secs(62 * 60);
    const DOCUMENT_LIMIT: Duration = Duration::from_secs(40 * 60);
    /// More than half of the limit of the document: the read fits only when the checks leave most of it.
    const READ_TIME: Duration = Duration::from_secs(24 * 60);

    /// Returns `READ_TEXT` after `READ_TIME`.
    struct Steady;

    impl Plugin for Steady {
        fn name(&self) -> &str {
            BACKEND
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for Steady {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
            pass(READ_TIME).await;
            Ok(ExtractedDocument {
                content: READ_TEXT.to_owned(),
                mime_type: "text/plain".into(),
                ..Default::default()
            })
        }
    }

    /// Pages of ordinary text that only the check for text in pictures would render, and then one page
    /// that the structure checks send to OCR.
    #[test]
    fn a_document_past_half_of_its_limit_reads_the_page_sent_to_ocr_and_names_the_unchecked_pages() {
        let ordinary = text(&[&[NATIVE][..], &BODY].concat(), 0);
        let mut pages = vec![ordinary; UNCHECKED_PAGES];
        pages.push(over_scan(&text(&[NATIVE], 0)));
        let input = ExtractInput::from_bytes(document(&pages), "application/pdf", None);
        let token = crate::cancellation::CancellationToken::new();
        let mut config = backend_config(DOCUMENT_LIMIT, Arc::new(Steady));
        config.runtime.cancel_token = Some(token.clone());
        let engine = Engine::builder().build();

        let result = run(async {
            token.set_job_limit(JOB);
            pass(JOB_USED).await;
            engine.extract_on_current_stack(input, &config).await
        })
        .expect("the time limit is not an error");

        assert!(JOB - JOB_USED + MINUTE < DOCUMENT_LIMIT, "the job ends first");
        let document = &result.results[0];
        let warnings = &document.processing_warnings;
        assert!(
            document.content.contains(READ_TEXT),
            "the page sent to OCR is read: {warnings:?}"
        );
        assert_eq!(
            document.content.matches(NATIVE).count(),
            UNCHECKED_PAGES,
            "every unchecked page keeps its text: {warnings:?}"
        );
        // The page sent to OCR is one of them: another check sends it. ~keep
        let unchecked = format!("{} pages were not checked for text in pictures", UNCHECKED_PAGES + 1);
        assert!(
            warnings.iter().any(|warning| warning.message.contains(&unchecked)),
            "{warnings:?}"
        );
    }
}
