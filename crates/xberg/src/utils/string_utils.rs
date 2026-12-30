use super::DecodeOutcome;
use ahash::AHashMap;
use chardetng::EncodingDetector;
use encoding_rs::Encoding;
use regex::Regex;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::env;
use std::sync::LazyLock;
use std::sync::RwLock;

static CONTROL_CHARS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x00-\x08\x0B-\x0C\x0E-\x1F\x7F-\x9F]")
        .expect("Control chars regex pattern is valid and should compile")
});
static NEVER_CONTENT_CONTROLS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\x00-\x08\x0B\x0E-\x1F\x7F-\x9F]")
        .expect("Never-content control chars regex pattern is valid and should compile")
});
static REPLACEMENT_CHARS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\u{FFFD}+").expect("Replacement chars regex pattern is valid and should compile"));
static ISOLATED_COMBINING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\u{0300}-\u{036F}]+")
        .expect("Isolated combining diacritics regex pattern is valid and should compile")
});
static HEBREW_AS_CYRILLIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\u{0400}-\u{04FF}]{3,}")
        .expect("Hebrew misencoded as Cyrillic regex pattern is valid and should compile")
});

struct EncodingCache {
    entries: AHashMap<String, &'static Encoding>,
    order: VecDeque<String>,
    max_entries: usize,
    max_bytes: usize,
    current_bytes: usize,
}

impl EncodingCache {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: AHashMap::new(),
            order: VecDeque::with_capacity(max_entries),
            max_entries,
            max_bytes,
            current_bytes: 0,
        }
    }

    fn get(&mut self, key: &str) -> Option<&'static Encoding> {
        if let Some(&encoding) = self.entries.get(key) {
            if let Some(pos) = self.order.iter().position(|existing| existing == key)
                && pos + 1 != self.order.len()
                && let Some(entry) = self.order.remove(pos)
            {
                self.order.push_back(entry);
            }
            return Some(encoding);
        }

        None
    }

    fn insert(&mut self, key: String, encoding: &'static Encoding) {
        let key_len = key.len();

        if let Some(pos) = self.order.iter().position(|existing| existing == &key) {
            self.order.remove(pos);
            self.current_bytes = self.current_bytes.saturating_sub(key_len);
        }

        if self.entries.contains_key(&key) {
            self.current_bytes = self.current_bytes.saturating_sub(key_len);
        }

        self.entries.insert(key.clone(), encoding);
        self.current_bytes = self.current_bytes.saturating_add(key_len);
        self.order.push_back(key);

        self.enforce_bounds();
    }

    fn enforce_bounds(&mut self) {
        while self.order.len() > self.max_entries || self.current_bytes > self.max_bytes {
            if let Some(oldest) = self.order.pop_front() {
                if self.entries.remove(&oldest).is_some() {
                    self.current_bytes = self.current_bytes.saturating_sub(oldest.len());
                }
            } else {
                break;
            }
        }
    }
}

const DEFAULT_CACHE_MAX_ENTRIES: usize = 256;
const DEFAULT_CACHE_MAX_BYTES: usize = 256 * 1024;
const CACHE_ENV_MAX_ENTRIES: &str = "XBERG_ENCODING_CACHE_MAX_ENTRIES";
const CACHE_ENV_MAX_BYTES: &str = "XBERG_ENCODING_CACHE_MAX_BYTES";

fn cache_limits() -> (usize, usize) {
    let max_entries = env::var(CACHE_ENV_MAX_ENTRIES)
        .ok()
        .and_then(|val| val.parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_CACHE_MAX_ENTRIES);

    let max_bytes = env::var(CACHE_ENV_MAX_BYTES)
        .ok()
        .and_then(|val| val.parse::<usize>().ok())
        .filter(|&v| v >= 1)
        .unwrap_or(DEFAULT_CACHE_MAX_BYTES);

    (max_entries, max_bytes)
}

static ENCODING_CACHE: LazyLock<RwLock<EncodingCache>> = LazyLock::new(|| {
    let (entries, bytes) = cache_limits();
    RwLock::new(EncodingCache::new(entries, bytes))
});

#[inline]
fn chain_replacements<'a>(mut text: Cow<'a, str>, replacements: &[(&Regex, &str)]) -> Cow<'a, str> {
    for (pattern, replacement) in replacements {
        if pattern.is_match(&text) {
            text = Cow::Owned(pattern.replace_all(&text, *replacement).into_owned());
        }
    }
    text
}

fn calculate_cache_key(data: &[u8]) -> String {
    use ahash::{AHasher, RandomState};
    use std::hash::{Hash, Hasher};

    // Hash every byte: two documents that share their first kilobyte and their length
    // can still be in different encodings (a long ASCII header over Korean or Japanese
    // rows), and a sampled key handed the second one the first one's encoding. The
    // length and a second, independently seeded hash sit beside the first so a 64-bit
    // collision alone cannot hand one document another's encoding. ~keep
    let mut primary = AHasher::default();
    data.hash(&mut primary);
    let check = RandomState::with_seeds(0x9E37_79B9, 0x85EB_CA6B, 0xC2B2_AE35, 0x27D4_EB2F).hash_one(data);
    format!("{}:{:x}:{:x}", data.len(), primary.finish(), check)
}

/// Decode raw bytes into UTF-8, using heuristics and fallback encodings when necessary.
///
/// The function prefers an explicit `encoding`, falls back to the cached guess, probes
/// an encoding detector, and finally tries a small curated list before returning a
/// mojibake-cleaned string.
///
/// Thin wrapper over [`super::decode_with_provenance`] for the many existing callers
/// that only want the text. Callers that need to know whether the decode was lossy
/// should call [`super::decode_with_provenance`] directly (#395): a non-UTF-8 decode
/// has its U+FFFD markers stripped by the mojibake cleanup before it gets here, so
/// checking the returned `String` for one cannot detect a lossy decode (valid UTF-8
/// is returned as written, so a U+FFFD in it is real content).
pub(crate) fn safe_decode(byte_data: &[u8], encoding: Option<&str>) -> String {
    let outcome = super::decode_with_provenance(byte_data, encoding);
    // Surface the provenance this wrapper otherwise discards so it is not silently
    // lost for every caller that has not migrated to `decode_with_provenance` yet
    // (#395) -- cheap at `trace` level, and the only place in a `safe_decode`-only
    // call chain where `fell_back` / `replaced_characters` are ever inspected.
    tracing::trace!(
        target: "xberg::encoding",
        fell_back = outcome.fell_back,
        replaced_characters = outcome.replaced_characters,
        "safe_decode provenance"
    );
    outcome.text
}

/// Decode raw bytes into UTF-8 like [`safe_decode`], but report fallback/replacement
/// provenance captured at the point each decode actually happens -- before
/// [`fix_mojibake_internal`] can strip the only evidence of a lossy decode (#395).
pub(crate) fn safe_decode_with_provenance(byte_data: &[u8], encoding: Option<&str>) -> DecodeOutcome {
    safe_decode_with_check(byte_data, encoding, |_| Ok::<_, std::convert::Infallible>(()))
        .unwrap_or_else(|never| match never {})
}

/// Decode using the usual charset selection and fallback. Run a caller's allocation
/// check for each candidate passed to encoding_rs.
pub(crate) fn safe_decode_with_check<E>(
    byte_data: &[u8],
    encoding: Option<&str>,
    check: impl Fn(&'static Encoding) -> Result<(), E>,
) -> Result<DecodeOutcome, E> {
    if byte_data.is_empty() {
        return Ok(DecodeOutcome {
            text: String::new(),
            fell_back: false,
            replaced_characters: false,
        });
    }

    let requested = encoding.and_then(|enc_name| Encoding::for_label(enc_name.as_bytes()));

    // Valid UTF-8 needs no detection and no mojibake cleanup: the cleanup deletes form
    // feeds, U+FFFD and every combining mark in U+0300-U+036F, which in valid text are
    // content (page breaks, decomposed accents, Vietnamese tone marks). Return it as
    // written, without a byte-order mark, as `encoding_rs` would. Controls that are never
    // content (NUL, C0 other than tab, newline, carriage return and form feed, DEL, C1)
    // are still stripped. ~keep
    if requested.is_none_or(|enc| enc == encoding_rs::UTF_8)
        && let Ok(text) = std::str::from_utf8(byte_data)
    {
        return Ok(DecodeOutcome {
            text: NEVER_CONTENT_CONTROLS
                .replace_all(text.strip_prefix('\u{FEFF}').unwrap_or(text), "")
                .into_owned(),
            fell_back: false,
            replaced_characters: false,
        });
    }

    if let Some(enc) = requested {
        check(enc)?;
        return Ok(decode_with(enc, byte_data));
    }

    let cache_key = calculate_cache_key(byte_data);

    if let Some(cached_encoding) = cached_encoding(&cache_key) {
        check(cached_encoding)?;
        return decode_guessed_with_check(cached_encoding, byte_data, &check);
    }

    let mut detector = EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    detector.feed(byte_data, true);
    let guessed_encoding = detector.guess(None, chardetng::Utf8Detection::Allow);
    check(guessed_encoding)?;
    let outcome = decode_guessed_with_check(guessed_encoding, byte_data, &check)?;
    cache_encoding(cache_key, guessed_encoding);
    Ok(outcome)
}

/// A cached guess follows the same fallback and provenance rules as a fresh guess.
fn decode_guessed_with_check<E>(
    guessed_encoding: &'static Encoding,
    byte_data: &[u8],
    check: &impl Fn(&'static Encoding) -> Result<(), E>,
) -> Result<DecodeOutcome, E> {
    let (decoded, actual_encoding, had_errors) = guessed_encoding.decode(byte_data);

    let fallback = if had_errors {
        decode_with_single_byte_fallback(byte_data, check)?
    } else {
        None
    };
    if let Some(outcome) = fallback {
        return Ok(outcome);
    }

    let final_text = fix_mojibake_internal(&decoded).into_owned();

    if had_errors {
        warn_on_low_confidence_decode(&final_text, guessed_encoding);
    }

    Ok(DecodeOutcome {
        text: final_text,
        fell_back: actual_encoding != encoding_rs::UTF_8,
        replaced_characters: had_errors,
    })
}

/// Decode `byte_data` with a known `encoding` and clean up mojibake, reporting whether the decode
/// fell back from UTF-8 and whether it had to substitute replacement characters.
fn decode_with(encoding: &'static Encoding, byte_data: &[u8]) -> DecodeOutcome {
    let (decoded, actual_encoding, had_errors) = encoding.decode(byte_data);
    DecodeOutcome {
        text: fix_mojibake_internal(&decoded).into_owned(),
        fell_back: actual_encoding != encoding_rs::UTF_8,
        replaced_characters: had_errors,
    }
}

/// Look `cache_key` up in the shared encoding cache. The write lock is taken for what is logically
/// a read because the lookup updates LRU order; a poisoned lock degrades to a miss rather than
/// failing the decode. ~keep
fn cached_encoding(cache_key: &str) -> Option<&'static Encoding> {
    // OSError/RuntimeError must bubble up - system errors need user reports ~keep
    match ENCODING_CACHE.write() {
        Ok(mut cache) => cache.get(cache_key),
        Err(e) => {
            // Lock poisoning should never happen in normal operation ~keep
            tracing::debug!(error = %e, "encoding cache read lock poisoned; continuing without cache");
            None
        }
    }
}

/// Memoise an encoding guess after the decode has passed its allocation checks.
fn cache_encoding(cache_key: String, guessed_encoding: &'static Encoding) {
    // OSError/RuntimeError must bubble up - system errors need user reports ~keep
    match ENCODING_CACHE.write() {
        Ok(mut cache) => {
            cache.insert(cache_key, guessed_encoding);
        }
        Err(e) => {
            // Lock poisoning should never happen in normal operation ~keep
            tracing::debug!(error = %e, "encoding cache write lock poisoned; continuing without cache");
        }
    }
}

/// Single-byte encodings retried, in order, when the detected encoding decoded with errors. The
/// first candidate that decodes cleanly and looks like readable text wins. ~keep
const SINGLE_BYTE_FALLBACK_ENCODINGS: &[&str] = &[
    "windows-1255",
    "iso-8859-8",
    "windows-1256",
    "iso-8859-6",
    "windows-1252",
    "cp1251",
];

/// Retry [`SINGLE_BYTE_FALLBACK_ENCODINGS`] against `byte_data`, returning the first clean decode
/// whose text confidence clears 0.5.
fn decode_with_single_byte_fallback<E>(
    byte_data: &[u8],
    check: &impl Fn(&'static Encoding) -> Result<(), E>,
) -> Result<Option<DecodeOutcome>, E> {
    for enc_name in SINGLE_BYTE_FALLBACK_ENCODINGS {
        if let Some(enc) = Encoding::for_label(enc_name.as_bytes()) {
            check(enc)?;
            let (test_decoded, test_actual_encoding, test_errors) = enc.decode(byte_data);
            if !test_errors && calculate_text_confidence_internal(&test_decoded) > 0.5 {
                return Ok(Some(DecodeOutcome {
                    text: fix_mojibake_internal(&test_decoded).into_owned(),
                    fell_back: test_actual_encoding != encoding_rs::UTF_8,
                    // Gated on `!test_errors` above, so this is always false --
                    // the candidate is only accepted when it decoded cleanly.
                    replaced_characters: false,
                }));
            }
        }
    }

    Ok(None)
}

/// Emit a debug event when a decode that needed replacement characters also produced text that
/// scores poorly, which is the signature of a wrong encoding guess rather than a noisy source.
fn warn_on_low_confidence_decode(final_text: &str, guessed_encoding: &'static Encoding) {
    let confidence = calculate_text_confidence_internal(final_text);
    if confidence < 0.6 {
        let preview: String = final_text.chars().filter(|c| !c.is_control()).take(80).collect();

        tracing::debug!(
            target: "xberg::encoding",
            "safe_decode produced low-confidence output after fallback attempts; encoding={}, confidence={:.3}, len={}, preview=\"{}\"",
            guessed_encoding.name(),
            confidence,
            final_text.len(),
            preview
        );
    }
}

fn calculate_text_confidence_internal(text: &str) -> f64 {
    if text.is_empty() {
        return 0.0;
    }

    let total_chars = text.len() as f64;

    let replacement_count = REPLACEMENT_CHARS.find_iter(text).count() as f64;
    let control_count = CONTROL_CHARS.find_iter(text).count() as f64;

    let penalty = (replacement_count + control_count * 2.0) / total_chars;

    let readable_chars = text
        .chars()
        .filter(|c| c.is_ascii_graphic() || c.is_whitespace())
        .count() as f64;

    let readability_score = readable_chars / total_chars;

    let cyrillic_matches = HEBREW_AS_CYRILLIC.find_iter(text);
    let cyrillic_length: usize = cyrillic_matches.map(|m| m.len()).sum();

    let mut final_penalty = penalty;
    if cyrillic_length as f64 > total_chars * 0.1 {
        final_penalty += 0.3;
    }

    (readability_score - final_penalty).clamp(0.0, 1.0)
}

fn fix_mojibake_internal(text: &str) -> Cow<'_, str> {
    if text.is_empty() {
        return Cow::Borrowed("");
    }

    let replacements = [
        (&*CONTROL_CHARS, ""),
        (&*REPLACEMENT_CHARS, ""),
        (&*ISOLATED_COMBINING, ""),
    ];

    chain_replacements(Cow::Borrowed(text), &replacements)
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::Encoding;

    #[test]
    fn test_safe_decode_empty() {
        assert_eq!(safe_decode(b"", None), "");
    }

    #[test]
    fn test_safe_decode_ascii() {
        let text = b"Hello, World!";
        assert_eq!(safe_decode(text, None), "Hello, World!");
    }

    #[test]
    fn test_safe_decode_utf8() {
        let text = "Hello, 世界! مرحبا".as_bytes();
        assert_eq!(safe_decode(text, None), "Hello, 世界! مرحبا");
    }

    /// #395: `safe_decode` must remain a pure wrapper over
    /// `safe_decode_with_provenance` -- the text it returns must never diverge from
    /// the `text` field of the provenance-carrying call, for any input.
    #[test]
    fn should_return_same_text_as_provenance_wrapper_for_every_input() {
        let cases: &[(&[u8], Option<&str>)] = &[
            (b"", None),
            (b"Hello, World!", None),
            ("Hello, 世界! مرحبا".as_bytes(), None),
            (&[b'A', 0xFF, 0xFE, b'B'], Some("utf-8")),
            (&[b'r', 0xE9, b's', 0xE9], Some("windows-1252")),
        ];

        for (bytes, encoding) in cases {
            assert_eq!(
                safe_decode(bytes, *encoding),
                safe_decode_with_provenance(bytes, *encoding).text,
                "safe_decode diverged from safe_decode_with_provenance for {bytes:?} / {encoding:?}"
            );
        }
    }

    #[test]
    fn should_report_no_fallback_and_no_replacement_for_empty_input() {
        let outcome = safe_decode_with_provenance(b"", None);
        assert_eq!(outcome.text, "");
        assert!(!outcome.fell_back);
        assert!(!outcome.replaced_characters);
    }

    #[test]
    fn should_report_no_fallback_and_no_replacement_for_valid_utf8() {
        let input = "Hello, 世界! مرحبا".as_bytes();
        let outcome = safe_decode_with_provenance(input, None);

        assert_eq!(outcome.text, "Hello, 世界! مرحبا");
        assert!(!outcome.fell_back, "valid UTF-8 must not report a fallback");
        assert!(
            !outcome.replaced_characters,
            "valid UTF-8 must not report a replacement"
        );
    }

    /// windows-1252 maps every byte 0x00-0xFF (WHATWG Encoding Standard), so an
    /// explicit windows-1252 decode can reinterpret bytes but never drop them.
    #[test]
    fn should_report_fallback_without_replacement_for_windows_1252_bytes() {
        let input: &[u8] = &[b'r', 0xE9, b's', b'u', b'm', 0xE9];
        let outcome = safe_decode_with_provenance(input, Some("windows-1252"));

        assert_eq!(outcome.text, "résumé");
        assert!(
            outcome.fell_back,
            "windows-1252 is not UTF-8, so this must report a fallback"
        );
        assert!(
            !outcome.replaced_characters,
            "windows-1252 maps every byte 0x00-0xFF, so no replacement character can occur"
        );
    }

    /// #395: this is the case that used to be undetectable under `quality` -- the
    /// text has its U+FFFD characters stripped by `fix_mojibake_internal`, but
    /// `replaced_characters` must still report the loss because it is captured
    /// before that cleanup runs.
    #[test]
    fn should_report_replacement_when_utf8_decode_forces_it() {
        let input: &[u8] = &[b'A', 0xFF, 0xFE, b'B'];
        let outcome = safe_decode_with_provenance(input, Some("utf-8"));

        assert_eq!(outcome.text, "AB", "fix_mojibake_internal strips the U+FFFD characters");
        assert!(!outcome.fell_back, "UTF-8 was used, so this must not report a fallback");
        assert!(
            outcome.replaced_characters,
            "undecodable bytes must be reported as a replacement"
        );
    }

    /// Two documents with the same first kilobyte and the same length, one in CP949 and
    /// one in Shift_JIS, are each decoded in their own encoding.
    #[test]
    fn should_not_reuse_the_encoding_of_a_document_that_only_shares_a_prefix() {
        let header = format!("{}\n", "id,name,note,".repeat(80));
        let korean = "\u{AC00}\u{B098}\u{B2E4} \u{D55C}\u{AD6D}\u{C5B4} \u{BB38}\u{C11C}\u{C785}\u{B2C8}\u{B2E4}. \u{AC80}\u{C9C4} \u{C548}\u{B0B4}\u{BB38}\u{C744} \u{BCF4}\u{B0C8}\u{B2E4}.\n".repeat(6);
        let japanese = "\u{65E5}\u{672C}\u{8A9E}\u{306E}\u{6587}\u{66F8}\u{3067}\u{3059}\u{3002}\u{691C}\u{8A3A}\u{306E}\u{6848}\u{5185}\u{3092}\u{9001}\u{308A}\u{307E}\u{3057}\u{305F}\u{3002}\n".repeat(6);
        let mut korean_bytes = header.clone().into_bytes();
        korean_bytes.extend_from_slice(&encoding_rs::EUC_KR.encode(&korean).0);
        let mut japanese_bytes = header.clone().into_bytes();
        japanese_bytes.extend_from_slice(&encoding_rs::SHIFT_JIS.encode(&japanese).0);
        let longest = korean_bytes.len().max(japanese_bytes.len());
        korean_bytes.resize(longest, b' ');
        japanese_bytes.resize(longest, b' ');
        assert_eq!(korean_bytes.len(), japanese_bytes.len());
        assert!(header.len() > 1024);

        let korean_text = safe_decode(&korean_bytes, None);
        let japanese_text = safe_decode(&japanese_bytes, None);

        assert!(korean_text.starts_with(&format!("{header}{korean}")), "{korean_text}");
        assert!(
            japanese_text.starts_with(&format!("{header}{japanese}")),
            "{japanese_text}"
        );
    }

    /// Valid UTF-8 is content as written: decomposed accents, form feeds and a literal
    /// U+FFFD survive, with or without an explicit UTF-8 label.
    #[test]
    fn should_keep_valid_utf8_text_as_written() {
        let text = "Cafe\u{301} cre\u{300}me. Tie\u{302}\u{301}ng Vie\u{323}\u{302}t\npage one\u{c}page two \u{FFFD}";
        for encoding in [None, Some("utf-8")] {
            let outcome = safe_decode_with_provenance(text.as_bytes(), encoding);
            assert_eq!(outcome.text, text, "{encoding:?}");
            assert!(!outcome.fell_back && !outcome.replaced_characters, "{encoding:?}");
        }
        let with_bom = format!("\u{FEFF}{text}");
        assert_eq!(safe_decode(with_bom.as_bytes(), None), text);
    }

    /// Valid UTF-8 keeps its content characters but loses NUL, ESC, DEL and C1 controls.
    #[test]
    fn should_strip_never_content_controls_from_valid_utf8() {
        let input = "a\u{0}b\u{1B}c\u{7F}d\u{85}e\tf\ng\rh\u{c}i";
        for encoding in [None, Some("utf-8")] {
            assert_eq!(
                safe_decode_with_provenance(input.as_bytes(), encoding).text,
                "abcde\tf\ng\rh\u{c}i",
                "{encoding:?}"
            );
        }
    }

    #[test]
    fn should_apply_the_same_fallback_to_cold_and_warm_guesses() {
        let mut bytes = b"[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,Guide,0,0,0,,".to_vec();
        bytes.extend(std::iter::repeat_n(b'A', 320));
        bytes.extend_from_slice("世界にこんにちは。".repeat(5).as_bytes());
        bytes.extend_from_slice(&[0x80, 0x0A]);

        let key = calculate_cache_key(&bytes);
        assert!(cached_encoding(&key).is_none());
        let cold = safe_decode_with_provenance(&bytes, None);
        let guessed = cached_encoding(&key).expect("the guess must be cached for the warm read");
        assert!(guessed.decode(&bytes).2, "the guess must require a fallback");
        let warm = safe_decode_with_provenance(&bytes, None);
        assert!(!cold.replaced_characters);
        assert_eq!(warm.text, cold.text);
        assert_eq!(warm.fell_back, cold.fell_back);
        assert_eq!(warm.replaced_characters, cold.replaced_characters);
    }

    #[test]
    fn test_encoding_cache_eviction() {
        let mut cache = EncodingCache::new(4, 64);

        let encoding = Encoding::for_label(b"utf-8").expect("utf-8 encoding should exist");

        for i in 0..8 {
            cache.insert(format!("key{}", i), encoding);
        }

        assert!(cache.entries.len() <= 4);
        assert!(!cache.entries.contains_key("key0"));
        assert!(cache.entries.contains_key("key7"));
    }

    #[test]
    fn test_encoding_cache_byte_limit_eviction() {
        let mut cache = EncodingCache::new(16, 16);

        let encoding = Encoding::for_label(b"utf-8").expect("utf-8 encoding should exist");

        cache.insert("short".to_string(), encoding);
        cache.insert("much-longer-key".to_string(), encoding);

        assert!(cache.entries.contains_key("much-longer-key"));
        assert!(!cache.entries.contains_key("short"));
    }
}
