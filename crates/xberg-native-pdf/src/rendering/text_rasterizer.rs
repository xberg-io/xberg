//! Text rasterizer - renders PDF text using tiny-skia.
//!
//! Text rendering in PDF is complex because:
//! - Fonts may be embedded or use standard PDF fonts
//! - Character encoding varies (identity-H, MacRoman, custom ToUnicode, etc.)
#![allow(clippy::collapsible_if, clippy::vec_box)]
//! - Glyph positioning is explicit via TJ arrays
//!
//! This module provides a text rendering implementation that:
//! - Uses system fonts as fallback when embedded fonts aren't available
//! - Renders text using harfrust for shaping and tiny-skia for drawing glyph paths

use super::page_renderer::FontSource;
use super::page_renderer::GlyphWork;
use super::{create_fill_paint, create_stroke_paint, guarded_fill_path, guarded_stroke_path};
use crate::content::GraphicsState;
use crate::content::operators::TextElement;
use crate::document::PdfDocument;
use crate::error::{Error, Result};
use crate::fonts::unicode_decode::{DecodePolicy, GlyphDropTally, TextCharIter, char_codes_with_len};
use std::collections::HashMap;
use std::sync::Arc;

use skrifa::font::Kind;
use skrifa::font::glyph::outline::DrawOptions;
use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::GlyphMetrics;
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::raw::tables::cmap::PlatformId;
use skrifa::{DrawMemory, FontRef, GlyphId, MetadataProvider};
use tiny_skia::{Paint, PathBuilder, Pixmap, Transform};

/// Outline pen that converts fontations paths to tiny-skia paths.
struct SkiaOutlineBuilder<'a>(&'a mut PathBuilder);

impl OutlinePen for SkiaOutlineBuilder<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

/// Classify an embedded font's cmap tables in a single parse pass.
///
/// Returns `(is_byte_indexed_only, has_unicode_cmap)`:
/// - `is_byte_indexed_only`: only a Macintosh byte-indexed cmap present →
///   use `render_cid_direct` rather than Unicode shaping.
/// - `has_unicode_cmap`: a Unicode/Windows cmap is present → Unicode shaping
///   is likely to produce non-.notdef glyphs; use `render_unicode_text`.
///
/// This is a zero-copy `read-fonts` table probe (no glyph parsing, no
/// shaping), cheap enough to run per call. It was previously memoised in a
/// process-wide `HashMap` keyed on `Arc::as_ptr(data)`, but that key is
/// unsound under concurrency: when an `Arc<Vec<u8>>` font buffer is dropped
/// (font-cache eviction / per-page renderer reset) and the allocator
/// recycles its address for an unrelated font, the stale entry was returned,
/// flipping the render branch and surfacing as an intermittent
/// `ParseException [1000]` under concurrent rendering (issue #505).
/// Computing it locally removes the shared mutable state entirely.
fn classify_embedded_font(data: &Arc<Vec<u8>>) -> (bool, bool) {
    (|| {
        let font = FontRef::new(data).ok()?;
        let cmap = font.cmap().ok()?;
        let mut saw_byte_indexed = false;
        let mut saw_unicode = false;
        for record in cmap.encoding_records() {
            match record.platform_id() {
                PlatformId::Unicode => saw_unicode = true,
                PlatformId::Windows if record.encoding_id() == 1 || record.encoding_id() == 10 => {
                    saw_unicode = true;
                }
                PlatformId::Macintosh if record.encoding_id() == 0 => saw_byte_indexed = true,
                _ => {}
            }
        }
        Some((saw_byte_indexed && !saw_unicode, saw_unicode))
    })()
    .unwrap_or((false, false))
}

/// Make a PDF-embedded font program outline-able by skrifa.
///
/// CFF subsets embedded as `FontFile3` routinely ship without an `hmtx` table,
/// because a PDF carries advances in the font dictionary's `/W` array rather
/// than in the font program. skrifa's CFF path hard-requires `hmtx`
/// (`GlyphHMetrics::new` returns `None` without it) and then reports the font
/// as having *no outline source at all*, so every glyph silently vanishes from
/// the page — ttf-parser outlined these fonts without complaint, which is why
/// the migration needed this. Synthesizing the table makes the charstrings
/// reachable again.
///
/// Only applied when the font genuinely has no outline source, so a well-formed
/// font is never rewritten. The synthetic advances are never read: this path
/// takes its advances from the PDF, not from the font program.
fn outlineable_font_bytes(data: &[u8], index: u32) -> std::borrow::Cow<'_, [u8]> {
    let Ok(font) = FontRef::from_index(data, index) else {
        return std::borrow::Cow::Borrowed(data);
    };
    if font.outline_glyphs().format().is_some() {
        return std::borrow::Cow::Borrowed(data);
    }
    crate::fonts::cmap_injector::inject_hmtx(data, &std::collections::HashMap::new())
        .map(std::borrow::Cow::Owned)
        .unwrap_or(std::borrow::Cow::Borrowed(data))
}

/// The face-level queries the rasterizer needs, backed by fontations.
///
/// `FontRef`, the outline collection and the charmap are all cheap
/// table-directory views over the same bytes, so this is rebuilt per render
/// call rather than cached. That is what allows `CachedFace` to hold nothing
/// that borrows, and hence to drop the `mem::transmute` to `'static` that the
/// previous two-parser arrangement required.
struct OutlineFace<'a> {
    font: FontRef<'a>,
    outlines: skrifa::outline::OutlineGlyphCollection<'a>,
    charmap: skrifa::charmap::Charmap<'a>,
    glyph_metrics: GlyphMetrics<'a>,
    units_per_em: f32,
}

impl<'a> OutlineFace<'a> {
    fn new(data: &'a [u8], index: u32) -> Option<Self> {
        let font = FontRef::from_index(data, index).ok()?;
        Some(Self::from_font(font))
    }

    fn from_font(font: FontRef<'a>) -> Self {
        let units_per_em = font.head().map(|head| head.units_per_em()).unwrap_or(1000) as f32;
        Self {
            outlines: font.outline_glyphs(),
            charmap: font.charmap(),
            glyph_metrics: GlyphMetrics::new(&font, Size::unscaled(), LocationRef::default()),
            units_per_em,
            font,
        }
    }

    fn units_per_em(&self) -> f32 {
        self.units_per_em
    }

    fn glyph_index(&self, ch: char) -> Option<GlyphId> {
        self.charmap.map(ch)
    }

    fn glyph_hor_advance(&self, glyph: GlyphId) -> Option<f32> {
        self.glyph_metrics.advance_width(glyph)
    }

    /// Draw `glyph` unhinted at font-unit scale. `None` when the font has no
    /// outline for it; `Some(())` when something was emitted to the pen.
    fn outline_glyph(&self, glyph: GlyphId, pen: &mut impl OutlinePen) -> Option<()> {
        let outline = self.outlines.get(glyph)?;
        let settings = DrawSettings::unhinted(Size::unscaled(), LocationRef::default());
        outline.draw(settings, pen).ok().map(|_| ())
    }

    /// Resolve a single PDF content byte to a GID via the font's own cmap.
    /// Prefers a byte-indexed (Macintosh Roman) subtable; falls back to the
    /// default Unicode resolution for ASCII-range bytes when none exists.
    fn cmap_byte_to_gid(&self, byte: u8) -> Option<u16> {
        if let Ok(cmap) = self.font.cmap() {
            for record in cmap.encoding_records() {
                if record.platform_id() == PlatformId::Macintosh
                    && record.encoding_id() == 0
                    && let Ok(subtable) = record.subtable(cmap.offset_data())
                    && let Some(gid) = subtable.map_codepoint(byte as u32)
                {
                    return Some(gid.to_u32() as u16);
                }
            }
        }
        self.glyph_index(byte as char).map(|g| g.to_u32() as u16)
    }
}

/// Where `paint_codes` finds the outlines of a font painted code by code.
enum DirectFace<'a, 'f> {
    Sfnt(&'a OutlineFace<'f>),
    /// An embedded Type 1 program (`/FontFile`), which has no cmap or CFF
    /// charset: its glyphs are found by name.
    Type1(&'a skrifa::Font),
}

impl DirectFace<'_, '_> {
    fn units_per_em(&self) -> f32 {
        match self {
            Self::Sfnt(face) => face.units_per_em(),
            Self::Type1(font) => f32::from(font.units_per_em()),
        }
    }

    /// The glyph for a simple font's code when neither a CFF map nor a
    /// CIDToGIDMap resolves it; 0 when the font has none.
    fn simple_glyph(&self, info: &crate::fonts::FontInfo, code: u8) -> u16 {
        match self {
            Self::Sfnt(face) => face.cmap_byte_to_gid(code).unwrap_or(0),
            Self::Type1(font) => type1_glyph(font, info, code).map_or(0, |glyph| glyph.to_u32() as u16),
        }
    }

    fn outline_glyph(&self, glyph: GlyphId, pen: &mut SkiaOutlineBuilder<'_>) -> Option<()> {
        match self {
            Self::Sfnt(face) => face.outline_glyph(glyph, pen),
            Self::Type1(font) => {
                let outline = font.outline_glyphs().get(glyph)?;
                outline
                    .draw(&DrawOptions::default(), DrawMemory::Scratch, pen)
                    .ok()
                    .map(|_| ())
            }
        }
    }
}

/// The glyph a simple font's code selects in its embedded Type 1 program,
/// following the font's encoding (ISO 32000-1 9.6.6.1): a `/Differences`
/// name, else the base encoding's glyph, which is the program's own built-in
/// encoding when `/Encoding` names none.
fn type1_glyph(font: &skrifa::Font, info: &crate::fonts::FontInfo, code: u8) -> Option<GlyphId> {
    use crate::fonts::Encoding;

    let Kind::Type1(program) = font.kind() else {
        return None;
    };
    // A built-in encoding names `.notdef` for every code it leaves empty. ~keep
    let real = |glyph: &GlyphId| *glyph != GlyphId::NOTDEF;
    let by_name = |name: &str| font.glyph_by_name(name).filter(real);
    let named_base = || crate::fonts::cff_encoding::base_encoding_glyph_name(&info.encoding, code).and_then(by_name);
    let builtin = || program.encoding()?.glyph_name(code).and_then(by_name);
    // The loader's character finds the glyph through the program's glyph names. ~keep
    let loader_base = || match &info.encoding {
        Encoding::Custom(chars) => chars
            .get(&code)
            .and_then(|&ch| font.charmap().map_unicode(ch))
            .filter(real),
        _ => named_base(),
    };
    // A base encoding `/Encoding` names wins, falling back to the built-in encoding for a program
    // whose glyph names have no Unicode; with none named the built-in encoding is the base. ~keep
    let base = || {
        if info.has_explicit_base_encoding {
            loader_base().or_else(builtin)
        } else {
            builtin().or_else(loader_base)
        }
    };
    info.diff_glyph_names
        .get(&code)
        .and_then(|name| by_name(name))
        .or_else(base)
}

/// Process-wide cache for the system font database.
///
/// `fontdb::Database::load_system_fonts()` walks every font directory on
/// the host and parses each face it finds, which typically takes several
/// seconds on first call. Before this cache was introduced, every
/// `TextRasterizer::new()` (and therefore every `PageRenderer::new()`)
/// paid that cost, and callers who constructed a fresh `PageRenderer`
/// per page — which is the obvious first-draft usage from the Python /
/// CLI surface — hit the scan once per page. A cold-cache ORAFOL 5400
/// render took ~4.1 s on a warm machine for a single page because of
/// this. See issue #331.
///
/// Switching to a process-wide `OnceLock<Arc<fontdb::Database>>` loads
/// the database exactly once per process, and every subsequent
/// `TextRasterizer` takes a cheap `Arc::clone` on its first system-font
/// lookup; a rasterizer that never needs one never triggers the scan. Wrapping
/// in `Arc` is important so that the cache is still cheaply shareable
/// across `TextRasterizer` instances in different rendering contexts
/// without re-copying the full parsed font metadata. Callers that want
/// a private / modified database can still construct one by hand and
/// bypass this cache via `TextRasterizer::with_fontdb()`.
static SYSTEM_FONTDB: std::sync::OnceLock<std::sync::Arc<fontdb::Database>> = std::sync::OnceLock::new();

fn system_fontdb() -> std::sync::Arc<fontdb::Database> {
    SYSTEM_FONTDB
        .get_or_init(|| {
            let mut db = fontdb::Database::new();
            super::generic_font_families::load_system_fonts(&mut db);
            // Guarantee a CJK-covering face exists no matter which fonts the
            // host has installed. Registered under its real family name
            // ("Droid Sans Fallback"), so the existing fallback resolver only
            // reaches it as a last resort — after any system CJK font (Noto
            // Sans/Serif CJK, SimSun, …). Without this, a composite (Type 0)
            // font that references a glyph collection but embeds no outlines
            // renders blank on CJK-fontless hosts. ISO 32000-2 §9.7.5.2: a
            // processor shall support the Adobe predefined character
            // collections even when the PDF embeds no outlines for them. ~keep
            #[cfg(feature = "cjk-render-fallback")]
            db.load_font_source(fontdb::Source::Binary(bundled_cjk_bytes()));
            std::sync::Arc::new(db)
        })
        .clone()
}

/// Whether this process has read the installed fonts.
#[doc(hidden)]
pub fn system_fontdb_initialized() -> bool {
    SYSTEM_FONTDB.get().is_some()
}

/// The database of [`FontSource::BundledOnly`]. The bundled Latin faces are not in
/// it: they are reached when a lookup finds nothing.
fn bundled_fontdb() -> std::sync::Arc<fontdb::Database> {
    static BUNDLED_FONTDB: std::sync::OnceLock<std::sync::Arc<fontdb::Database>> = std::sync::OnceLock::new();
    BUNDLED_FONTDB
        .get_or_init(|| {
            #[cfg_attr(not(feature = "cjk-render-fallback"), allow(unused_mut))]
            let mut db = fontdb::Database::new();
            #[cfg(feature = "cjk-render-fallback")]
            db.load_font_source(fontdb::Source::Binary(bundled_cjk_bytes()));
            std::sync::Arc::new(db)
        })
        .clone()
}

/// The bundled Droid Sans Fallback bytes, copied out of the binary once and
/// shared by the system font database and the render-time CJK fallback face.
#[cfg(feature = "cjk-render-fallback")]
fn bundled_cjk_bytes() -> Arc<Vec<u8>> {
    static BYTES: std::sync::OnceLock<Arc<Vec<u8>>> = std::sync::OnceLock::new();
    Arc::clone(BYTES.get_or_init(|| Arc::new(crate::fonts::form_fallback::render_cjk_fallback_bytes().to_vec())))
}

fn bundled_latin_face(text: &str, bold: bool) -> Option<Arc<Vec<u8>>> {
    let data = bundled_latin_bytes(bold);
    let face = OutlineFace::new(&data, 0)?;
    if !text.chars().all(char::is_whitespace)
        && !text
            .chars()
            .any(|ch| !ch.is_whitespace() && face.glyph_index(ch).is_some())
    {
        return None;
    }
    Some(data)
}

/// The bundled DejaVu Sans bytes, copied out of the binary once per weight.
fn bundled_latin_bytes(bold: bool) -> Arc<Vec<u8>> {
    use crate::fonts::bundled::{DEJAVU_SANS, DEJAVU_SANS_BOLD};

    static REGULAR: std::sync::OnceLock<Arc<Vec<u8>>> = std::sync::OnceLock::new();
    static BOLD: std::sync::OnceLock<Arc<Vec<u8>>> = std::sync::OnceLock::new();
    let (cached, bytes) = if bold {
        (&BOLD, DEJAVU_SANS_BOLD)
    } else {
        (&REGULAR, DEJAVU_SANS)
    };
    Arc::clone(cached.get_or_init(|| Arc::new(bytes.to_vec())))
}

/// The bundled DejaVu Sans as a parsed face, for the characters a substitute font lacks.
fn bundled_latin_fallback_face(bold: bool) -> Option<Arc<CachedFace>> {
    static REGULAR: std::sync::OnceLock<Option<Arc<CachedFace>>> = std::sync::OnceLock::new();
    static BOLD: std::sync::OnceLock<Option<Arc<CachedFace>>> = std::sync::OnceLock::new();
    let cached = if bold { &BOLD } else { &REGULAR };
    cached
        .get_or_init(|| CachedFace::new(bundled_latin_bytes(bold), 0).map(Arc::new))
        .clone()
}

/// The outline `face` has for `ch`, in font units, with its glyph. `None` when the face does not
/// map the character or its glyph draws nothing.
fn character_outline(face: &OutlineFace<'_>, ch: char) -> Option<(GlyphId, tiny_skia::Path)> {
    let glyph = face.glyph_index(ch)?;
    let mut path = PathBuilder::new();
    face.outline_glyph(glyph, &mut SkiaOutlineBuilder(&mut path))?;
    Some((glyph, path.finish()?))
}

/// Default byte budget of the process-wide font file cache.
const DEFAULT_FONT_FILE_CACHE_BYTES: usize = 128 * 1024 * 1024;

/// Byte-weighted LRU of whole-file font bytes, keyed by file path.
///
/// Every face of a `.ttc` collection resolves to the same path, so the file is
/// read and held once rather than once per face (20-70 MB for CJK
/// collections). In-memory sources (`Source::Binary`) bypass the cache, see
/// [`in_memory_font_bytes`]. When the
/// total exceeds the budget the least recently used files are evicted, along
/// with the parsed faces built over them; the entry just inserted always
/// stays, so a single font larger than the budget is still served.
struct FontFileCache {
    entries: HashMap<std::path::PathBuf, (Arc<Vec<u8>>, u64)>,
    total_bytes: usize,
    budget_bytes: usize,
    tick: u64,
}

impl FontFileCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
            budget_bytes: DEFAULT_FONT_FILE_CACHE_BYTES,
            tick: 0,
        }
    }

    fn get(&mut self, path: &std::path::Path) -> Option<Arc<Vec<u8>>> {
        self.tick += 1;
        let tick = self.tick;
        let (data, last_used) = self.entries.get_mut(path)?;
        *last_used = tick;
        Some(Arc::clone(data))
    }

    /// Insert `data` for `path` (keeping an existing entry), then evict down to
    /// the budget. Returns the shared bytes and the evicted buffers.
    fn insert(&mut self, path: &std::path::Path, data: Arc<Vec<u8>>) -> (Arc<Vec<u8>>, Vec<Arc<Vec<u8>>>) {
        if let Some(existing) = self.get(path) {
            return (existing, Vec::new());
        }
        self.total_bytes += data.len();
        self.entries.insert(path.to_path_buf(), (Arc::clone(&data), self.tick));
        (data, self.evict_to_budget(Some(path)))
    }

    fn evict_to_budget(&mut self, keep: Option<&std::path::Path>) -> Vec<Arc<Vec<u8>>> {
        let mut evicted = Vec::new();
        while self.total_bytes > self.budget_bytes {
            let oldest = self
                .entries
                .iter()
                .filter(|(path, _)| Some(path.as_path()) != keep)
                .min_by_key(|(_, (_, last_used))| *last_used)
                .map(|(path, _)| path.clone());
            let Some(path) = oldest else { break };
            if let Some((data, _)) = self.entries.remove(&path) {
                self.total_bytes -= data.len();
                evicted.push(data);
            }
        }
        evicted
    }

    fn clear(&mut self) -> Vec<Arc<Vec<u8>>> {
        self.total_bytes = 0;
        self.entries.drain().map(|(_, (data, _))| data).collect()
    }
}

static FONT_FILE_CACHE: std::sync::OnceLock<std::sync::Mutex<FontFileCache>> = std::sync::OnceLock::new();

fn font_file_cache() -> &'static std::sync::Mutex<FontFileCache> {
    FONT_FILE_CACHE.get_or_init(|| std::sync::Mutex::new(FontFileCache::new()))
}

/// Drop the parsed faces built over evicted font files; they would otherwise
/// keep the evicted bytes alive.
fn drop_faces_over(evicted: &[Arc<Vec<u8>>]) {
    if evicted.is_empty() {
        return;
    }
    if let Some(cache) = FACE_CACHE.get() {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, face| !evicted.iter().any(|data| Arc::ptr_eq(data, &face.data)));
    }
}

/// Release every cached font file and the faces parsed from them.
pub(crate) fn clear_font_file_cache() {
    let evicted = font_file_cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
    drop_faces_over(&evicted);
}

/// Set the byte budget of the font file cache, evicting down to it immediately.
pub(crate) fn set_font_file_cache_budget(bytes: usize) {
    let evicted = {
        let mut guard = font_file_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.budget_bytes = bytes;
        guard.evict_to_budget(None)
    };
    drop_faces_over(&evicted);
}

/// The bytes of an in-memory source. `fontdb` type-erases them, so the bundled
/// CJK face hands back its own `Arc` instead of a copy. Every other in-memory
/// source comes from a caller-supplied database and is copied.
fn in_memory_font_bytes(data: &[u8]) -> Arc<Vec<u8>> {
    #[cfg(feature = "cjk-render-fallback")]
    {
        let bundled = bundled_cjk_bytes();
        if std::ptr::eq(data, bundled.as_slice()) {
            return bundled;
        }
    }
    Arc::new(data.to_vec())
}

fn cached_font_bytes(id: fontdb::ID, db: &fontdb::Database) -> Option<(Arc<Vec<u8>>, u32)> {
    let info = db.face(id)?;
    match &info.source {
        fontdb::Source::Binary(data) => Some((in_memory_font_bytes(data.as_ref().as_ref()), info.index)),
        // `SharedFile` exists because of fontdb's `memmap` feature; nothing here creates one. ~keep
        fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => {
            if let Some(data) = font_file_cache().lock().unwrap_or_else(|e| e.into_inner()).get(path) {
                return Some((data, info.index));
            }
            let data = Arc::new(std::fs::read(path).ok()?);
            let (shared, evicted) = font_file_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(path, data);
            drop_faces_over(&evicted);
            Some((shared, info.index))
        }
    }
}

/// Whether the face came from the bundled-only database, then its ID and index: fontdb
/// IDs repeat across databases.
type FaceKey = (bool, fontdb::ID, u32);

/// Parsed font faces cached by fontdb ID.
///
/// Only owned data lives here: the font bytes, the `harfrust::Font` (an owned,
/// `Arc`-backed handle whose shared state holds the prepared shaping tables),
/// and the units-per-em. Views that borrow the bytes — `skrifa::FontRef` and
/// the outline/charmap collections built from it — are cheap table-directory
/// parses and are rebuilt per call from [`Self::font`].
///
/// This is what replaced the previous self-referential arrangement, which kept
/// a `FontRef<'static>` and a second `ttf_parser::Face<'static>` alive by
/// `mem::transmute` and needed hand-written `Send`/`Sync` impls to match. One
/// parser now serves both shaping and outlines, so nothing has to be
/// transmuted and the whole crate is free of `unsafe`.
struct CachedFace {
    data: Arc<Vec<u8>>,
    index: u32,
    shaping_font: harfrust::Font,
    pub units_per_em: f32,
}

/// Build the `harfrust::Font` over the shared bytes without copying them.
///
/// `Font` owns its source and carries the expensive per-font shaping state
/// (GSUB/GPOS/AAT tables, cmap cache) behind a shared handle, so a clone of a
/// cached `Font` reuses it while a fresh `Font::new` rebuilds it. ~keep
fn build_shaping_font(data: &Arc<Vec<u8>>, index: u32) -> Option<harfrust::Font> {
    let shared: Arc<Vec<u8>> = Arc::clone(data);
    let bytes: Arc<dyn AsRef<[u8]> + Send + Sync> = shared;
    harfrust::Font::new(bytes, index)
}

impl CachedFace {
    fn new(data: Arc<Vec<u8>>, index: u32) -> Option<Self> {
        let font = FontRef::from_index(&data, index).ok()?;
        let units_per_em = font.head().map(|head| head.units_per_em()).unwrap_or(1000) as f32;
        let shaping_font = build_shaping_font(&data, index)?;
        Some(CachedFace {
            data,
            index,
            shaping_font,
            units_per_em,
        })
    }

    /// Re-derive the borrowing view over the cached bytes.
    fn font(&self) -> FontRef<'_> {
        FontRef::from_index(&self.data, self.index).expect("font parsed successfully when the cache entry was built")
    }

    fn outline_face(&self) -> OutlineFace<'_> {
        OutlineFace::from_font(self.font())
    }
}

static FACE_CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<FaceKey, Arc<CachedFace>>>> =
    std::sync::OnceLock::new();

fn cached_face(key: FaceKey, data: Arc<Vec<u8>>) -> Option<Arc<CachedFace>> {
    let index = key.2;
    let cache = FACE_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get(&key) {
            return Some(entry.clone());
        }
    }
    let face = CachedFace::new(data, index)?;
    let arc = Arc::new(face);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard.insert(key, arc.clone());
    Some(arc)
}

/// Process-wide CJK fallback font — loaded once per process, shared by all
/// TextRasterizer instances.
///
/// Before this cache, every glyph that fell through to the CJK path called
/// `load_cjk_fallback()`, which iterated 7+ fontdb queries and cloned a
/// 10–20 MB Noto CJK binary. Now that work is done exactly once.
#[cfg(not(test))]
type CjkFallbackCache = std::sync::OnceLock<Option<(fontdb::ID, Arc<Vec<u8>>, u32)>>;
#[cfg(not(test))]
static CJK_FALLBACK: CjkFallbackCache = std::sync::OnceLock::new();
#[cfg(not(test))]
static BUNDLED_CJK_FALLBACK: CjkFallbackCache = std::sync::OnceLock::new();

fn find_cjk_fallback(db: &fontdb::Database) -> Option<(fontdb::ID, Arc<Vec<u8>>, u32)> {
    let prioritized_variants = [
        "Noto Sans CJK SC",
        "Noto Serif CJK SC",
        "Droid Sans Fallback",
        "SimSun",
        "WenQuanYi Micro Hei",
        "Noto Sans CJK JP",
        "Noto Serif CJK JP",
    ];
    for variant in prioritized_variants {
        let query = fontdb::Query {
            families: &[fontdb::Family::Name(variant)],
            weight: fontdb::Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            style: fontdb::Style::Normal,
        };
        if let Some(id) = db.query(&query) {
            if let Some((arc, idx)) = cached_font_bytes(id, db) {
                tracing::debug!(
                    "CJK fallback: matched '{}', idx={}, size={} bytes",
                    variant,
                    idx,
                    arc.len()
                );
                return Some((id, arc, idx));
            }
        }
    }
    let query = fontdb::Query {
        families: &[fontdb::Family::SansSerif],
        weight: fontdb::Weight::NORMAL,
        stretch: fontdb::Stretch::Normal,
        style: fontdb::Style::Normal,
    };
    if let Some(id) = db.query(&query) {
        if let Some((arc, idx)) = cached_font_bytes(id, db) {
            return Some((id, arc, idx));
        }
    }
    None
}

/// Tests run in one process against differently populated databases, so the
/// process-wide cache is bypassed there and each lookup sees its own database. ~keep
fn get_cjk_fallback_cached(db: &fontdb::Database, bundled_only: bool) -> Option<(fontdb::ID, Arc<Vec<u8>>, u32)> {
    #[cfg(test)]
    {
        let _ = bundled_only;
        find_cjk_fallback(db)
    }
    #[cfg(not(test))]
    {
        let cache = if bundled_only {
            &BUNDLED_CJK_FALLBACK
        } else {
            &CJK_FALLBACK
        };
        cache
            .get_or_init(|| find_cjk_fallback(db))
            .as_ref()
            .map(|(id, arc, idx)| (*id, Arc::clone(arc), *idx))
    }
}

/// Process-wide cache for the bundled Droid Sans Fallback face used by the
/// page-render substitution path (ISO 32000-2 §9.7.5.2 — predefined CIDFont
/// glyph supply).
///
/// Gated on `cjk-render-fallback`; when the feature is off the constant is
/// not compiled in and substitution falls through to the existing
/// system-font path. Cached once per process so we don't re-parse the 3.4 MB
/// font on every glyph paint.
#[cfg(feature = "cjk-render-fallback")]
static RENDER_CJK_FALLBACK_FACE: std::sync::OnceLock<Option<Arc<CachedFace>>> = std::sync::OnceLock::new();

#[cfg(feature = "cjk-render-fallback")]
fn render_cjk_fallback_face() -> Option<Arc<CachedFace>> {
    RENDER_CJK_FALLBACK_FACE
        .get_or_init(|| CachedFace::new(bundled_cjk_bytes(), 0).map(Arc::new))
        .clone()
}

/// Whether painting nothing is the expected outcome for a run, so a drop tally
/// would be a false positive: invisible text (render modes 3 and 7, an OCR layer
/// under a scanned image) and the glyphless fonts OCR tools emit, whose glyphs
/// all have empty outlines. `outline_glyph` cannot tell an empty glyph from a
/// missing one. Mirrors the gate `extractors/text` applies to the same
/// population. ~keep
fn drop_tally_is_expected(gs: &GraphicsState, base_font: &str) -> bool {
    gs.render_mode == 3 || gs.render_mode == 7 || base_font.to_uppercase().contains("GLYPHLESS")
}

/// What one decoded char of a Type0 run advances the cursor by.
#[derive(Debug, Clone, Copy, Default)]
struct CharAdvance {
    cid: u16,
    width: f32,
    w1y: f32,
    codes: usize,
    word_spaces: usize,
}

struct Type1ProgramEntry {
    bytes: Arc<Vec<u8>>,
    font: Option<skrifa::Font>,
}

struct RasterFont {
    font_id: Option<fontdb::ID>,
    font_data: Arc<Vec<u8>>,
    index: u32,
    use_cid_to_gid: bool,
}

/// Rasterizer for PDF text operations.
pub struct TextRasterizer {
    /// Keeps this rasterizer's entries apart in the process-wide face caches.
    bundled_only: bool,
    /// Font database for system font fallback, resolved through `load_fontdb`
    /// on the first lookup ([`Self::font_db`]).
    ///
    /// Building the system database scans every installed font, so a
    /// rasterizer whose text resolves entirely to embedded or bundled faces
    /// never pays for it. The scan itself is shared across rasterizers via
    /// the process-wide `SYSTEM_FONTDB` cache.
    fontdb: std::sync::OnceLock<std::sync::Arc<fontdb::Database>>,
    load_fontdb: fn() -> std::sync::Arc<fontdb::Database>,

    /// Fonts already named in a glyph-drop warning on the current page,
    /// keyed by font and drop reason so a second, different failure on the
    /// same font still surfaces.
    ///
    /// Page-scoped like `PageRenderer::k_zero_warning_emitted`: the renderer
    /// clears it at the start of every page via `reset_page_warnings`, so bulk
    /// ingestion warns on every page a broken font paints. Reporting is per
    /// text run, and the global sink is never drained by render-only callers,
    /// so a broken font would otherwise push one warning per Tj/TJ element
    /// (#991 asked for once per font).
    warned_fonts: std::sync::Mutex<std::collections::HashSet<(String, &'static str)>>,
    type0_ink_loss: std::sync::atomic::AtomicBool,
    /// Embedded programs parsed as Type 1 on the current page (`None` for
    /// one that is not), so a font is parsed once per page rather than once
    /// per text run. Holding the bytes' `Arc` keeps its address from being
    /// reused by another font while the entry lives (#505).
    type1_programs: std::sync::Mutex<Vec<Type1ProgramEntry>>,
    /// What the glyphs of the current text run may use. `None` outside a run, and without a limit.
    glyph_work: std::sync::Mutex<Option<GlyphWork>>,
}

pub(crate) struct GlyphPaint {
    fill: Option<Paint<'static>>,
    stroke: Option<(Paint<'static>, tiny_skia::Stroke)>,
}

impl GlyphPaint {
    pub(crate) fn new(gs: &GraphicsState, colors: Option<&super::page_renderer::ResolvedColors>) -> Self {
        let color = |mut paint: Paint<'static>, rgba: Option<(f32, f32, f32, f32)>| {
            if let Some((r, g, b, a)) = rgba {
                paint.set_color(tiny_skia::Color::from_rgba(r, g, b, a).unwrap_or(tiny_skia::Color::BLACK));
            }
            paint
        };
        let fill = matches!(gs.render_mode, 0 | 2 | 4 | 6)
            .then(|| color(create_fill_paint(gs, "Normal"), colors.and_then(|c| c.fill)));
        let stroke = matches!(gs.render_mode, 1 | 2 | 5 | 6).then(|| {
            let paint = color(create_stroke_paint(gs, "Normal"), colors.and_then(|c| c.stroke));
            let stroke = tiny_skia::Stroke {
                width: gs.line_width,
                line_cap: match gs.line_cap {
                    1 => tiny_skia::LineCap::Round,
                    2 => tiny_skia::LineCap::Square,
                    _ => tiny_skia::LineCap::Butt,
                },
                line_join: match gs.line_join {
                    1 => tiny_skia::LineJoin::Round,
                    2 => tiny_skia::LineJoin::Bevel,
                    _ => tiny_skia::LineJoin::Miter,
                },
                miter_limit: gs.miter_limit,
                dash: crate::rendering::stroke_dash(&gs.dash_pattern),
            };
            (paint, stroke)
        });
        Self { fill, stroke }
    }

    fn draw(
        &self,
        dest: &mut Pixmap,
        path: &tiny_skia::Path,
        glyph: Transform,
        user: Transform,
        clip: Option<&tiny_skia::Mask>,
    ) {
        self.draw_side(dest, path, glyph, user, clip, true);
        self.draw_side(dest, path, glyph, user, clip, false);
    }

    pub(crate) fn draw_side(
        &self,
        dest: &mut Pixmap,
        path: &tiny_skia::Path,
        glyph: Transform,
        user: Transform,
        clip: Option<&tiny_skia::Mask>,
        fill_side: bool,
    ) {
        if fill_side {
            if let Some(fill) = &self.fill {
                guarded_fill_path(dest, path, fill, tiny_skia::FillRule::Winding, glyph, clip);
            }
        } else if let Some((paint, stroke)) = &self.stroke
            && let Some(path) = glyph_in_user_space(path, glyph, user)
        {
            guarded_stroke_path(dest, &path, paint, stroke, user, clip);
        }
    }
}

pub(crate) fn glyph_user_inverse(user: Transform) -> Option<Transform> {
    user.invert().filter(Transform::is_finite)
}

fn glyph_in_user_space(path: &tiny_skia::Path, glyph: Transform, user: Transform) -> Option<tiny_skia::Path> {
    // Line width and dash lengths are in user space, independent of the text matrix. ~keep
    path.clone().transform(glyph_user_inverse(user)?.pre_concat(glyph))
}

#[derive(Clone, Copy)]
pub(crate) enum TextRun<'a> {
    String(&'a [u8]),
    Array(&'a [TextElement]),
}

pub(super) struct TextPaintContext<'a> {
    pub(super) transform: Transform,
    pub(super) gs: &'a GraphicsState,
    pub(super) color_override: Option<&'a crate::rendering::page_renderer::ResolvedColors>,
    pub(super) doc: &'a PdfDocument,
    pub(super) clip: Option<&'a tiny_skia::Mask>,
    pub(super) fonts: &'a HashMap<String, Arc<crate::fonts::FontInfo>>,
}

#[derive(Clone, Copy)]
struct GlyphPlacement<'a> {
    base_transform: Transform,
    gs: &'a GraphicsState,
}

struct UnicodeGlyphRun<'a> {
    text: &'a str,
    bytes: &'a [u8],
    font_info: Option<&'a crate::fonts::FontInfo>,
    pdf_font_name: &'a str,
    allow_fallback: bool,
    paint_missing_glyphs: bool,
}

type GlyphVisitor<'a> = dyn FnMut(&tiny_skia::Path, Transform, Transform) + 'a;

enum GlyphTarget<'a> {
    Paint {
        pixmap: &'a mut Pixmap,
        paint: &'a GlyphPaint,
        clip: Option<&'a tiny_skia::Mask>,
    },
    Visit(&'a mut GlyphVisitor<'a>),
}

impl GlyphTarget<'_> {
    fn glyph(&mut self, path: &tiny_skia::Path, glyph: Transform, user: Transform) {
        match self {
            Self::Paint { pixmap, paint, clip } => paint.draw(pixmap, path, glyph, user, *clip),
            Self::Visit(visit) => visit(path, glyph, user),
        }
    }
}

impl TextRasterizer {
    /// Create a new text rasterizer using the cached system font database,
    /// built on the first font lookup that needs it.
    pub fn new() -> Self {
        Self::with_fontdb_loader(system_fontdb)
    }

    /// Create a rasterizer whose font lookups are limited to `source`.
    pub(crate) fn for_source(source: FontSource) -> Self {
        match source {
            FontSource::SystemThenBundled => Self::new(),
            FontSource::BundledOnly => Self {
                bundled_only: true,
                ..Self::with_fontdb_loader(bundled_fontdb)
            },
        }
    }

    /// Construct with a caller-supplied font database. Bypasses the
    /// process-wide cache — useful for tests or callers that need to
    /// pre-populate the database with non-system fonts.
    #[allow(dead_code)]
    pub fn with_fontdb(fontdb: std::sync::Arc<fontdb::Database>) -> Self {
        Self {
            bundled_only: false,
            fontdb: std::sync::OnceLock::from(fontdb),
            load_fontdb: system_fontdb,
            warned_fonts: Default::default(),
            type0_ink_loss: Default::default(),
            type1_programs: Default::default(),
            glyph_work: Default::default(),
        }
    }

    /// Construct with a database that `load_fontdb` produces on the first
    /// font lookup.
    fn with_fontdb_loader(load_fontdb: fn() -> std::sync::Arc<fontdb::Database>) -> Self {
        Self {
            bundled_only: false,
            fontdb: std::sync::OnceLock::new(),
            load_fontdb,
            warned_fonts: Default::default(),
            type0_ink_loss: Default::default(),
            type1_programs: Default::default(),
            glyph_work: Default::default(),
        }
    }

    /// Forget which fonts a glyph-drop warning has named. `PageRenderer`
    /// calls this at the start of every page, making the warning
    /// once-per-font-per-page rather than once per process. The page's
    /// parsed Type 1 programs go with it, which bounds that cache to a page.
    pub(crate) fn reset_page_warnings(&self) {
        self.type0_ink_loss.store(false, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut warned) = self.warned_fonts.lock() {
            warned.clear();
        }
        if let Ok(mut programs) = self.type1_programs.lock() {
            programs.clear();
        }
    }

    /// Puts `work` in place for the glyphs that follow, and returns the one before it.
    pub(super) fn set_glyph_work(&self, work: Option<GlyphWork>) -> Option<GlyphWork> {
        std::mem::replace(&mut *self.glyph_work.lock().ok()?, work)
    }

    /// Draws or visits one glyph, unless the work of the run is used up.
    fn place_glyph(&self, target: &mut GlyphTarget<'_>, path: &tiny_skia::Path, glyph: Transform, user: Transform) {
        let fits = self
            .glyph_work
            .lock()
            .is_ok_and(|mut work| work.as_mut().is_none_or(|work| work.take(path, glyph)));
        if fits {
            target.glyph(path, glyph, user);
        }
    }

    /// The embedded program `data` parsed as a non-CID Type 1 font, or `None`
    /// when it is another format or does not parse.
    fn type1_program(&self, data: &Arc<Vec<u8>>) -> Option<skrifa::Font> {
        let mut programs = self.type1_programs.lock().ok()?;
        if let Some(entry) = programs.iter().find(|entry| Arc::ptr_eq(&entry.bytes, data)) {
            return entry.font.clone();
        }
        let bytes: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::clone(data) as _;
        let font = skrifa::Font::new(bytes, 0)
            .filter(|font| matches!(font.kind(), Kind::Type1(program) if !program.is_cid_keyed()));
        programs.push(Type1ProgramEntry {
            bytes: Arc::clone(data),
            font: font.clone(),
        });
        font
    }

    pub(super) fn type0_ink_loss(&self) -> bool {
        self.type0_ink_loss.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn record_type0_ink_loss(&self, tally: &GlyphDropTally, font: Option<&crate::fonts::FontInfo>) {
        if tally.reason().is_some() && font.is_some_and(|font| font.subtype == "Type0") {
            self.type0_ink_loss.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// True the first time this (font, reason) pair is seen since the last
    /// `reset_page_warnings` call.
    fn first_report_for(&self, font_name: &str, reason: &'static str) -> bool {
        match self.warned_fonts.lock() {
            Ok(mut warned) => warned.insert((font_name.to_string(), reason)),
            Err(_) => false,
        }
    }

    /// Emit the tally's warning for glyphs a paint path advanced past
    /// without drawing, subject to the page-scoped latch.
    fn report_drops(&self, tally: &GlyphDropTally, font_name: &str) {
        self.emit_drop_warning(tally, font_name, tally.warning("redacted"));
    }

    /// Emit the tally's warning for codes the decode could not map, so the
    /// shaped text never carried them. Only paths that paint from the
    /// decoded string may call this.
    fn report_omitted_drops(&self, tally: &GlyphDropTally, font: &crate::fonts::FontInfo, gs: &GraphicsState) {
        if drop_tally_is_expected(gs, &font.base_font) {
            return;
        }
        self.record_type0_ink_loss(tally, Some(font));
        self.emit_drop_warning(tally, &font.base_font, tally.warning_omitted("redacted"));
    }

    fn emit_drop_warning(
        &self,
        tally: &GlyphDropTally,
        font_name: &str,
        warning: Option<crate::extractors::warnings::Warning>,
    ) {
        let (Some(warning), Some(reason)) = (warning, tally.reason()) else {
            return;
        };
        if !self.first_report_for(font_name, reason) {
            return;
        }
        crate::diagnostics::diag_warn!(
            target: "xberg_native_pdf::fonts",
            operation = "render_glyph",
            error_code = "glyph_dropped",
            message = warning.message,
            "glyph rendering omitted content"
        );
        crate::extractors::warnings::record_warning(warning);
    }

    fn warn_font_not_found(_pdf_font_name: &str) {
        crate::diagnostics::diag_warn!(
            target: "xberg_native_pdf::fonts",
            operation = "resolve_font",
            error_code = "font_not_found",
            "no usable PDF font was found; text may render incorrectly; install common system fonts"
        );
    }

    fn warn_invalid_embedded_font(_pdf_font_name: &str) {
        crate::diagnostics::diag_warn!(
            target: "xberg_native_pdf::fonts",
            operation = "parse_embedded_font",
            error_code = "invalid_font_data",
            "embedded PDF font data could not be parsed; falling back to a system font"
        );
    }

    #[cfg(any(feature = "cjk-render-fallback", test))]
    fn warn_cjk_fallback_unavailable(_pdf_font_name: &str) {
        crate::diagnostics::diag_warn!(
            target: "xberg_native_pdf::fonts",
            operation = "load_cjk_fallback",
            error_code = "font_unavailable",
            "CJK predefined-CIDFont substitution is unavailable; falling back to advance-only rendering"
        );
    }

    /// Paint one text show and return its advance along the active writing axis.
    pub(super) fn render_text_run(
        &self,
        pixmap: &mut Pixmap,
        run: TextRun<'_>,
        context: TextPaintContext<'_>,
    ) -> Result<f32> {
        let TextPaintContext {
            transform,
            gs,
            color_override,
            doc,
            clip,
            fonts,
        } = context;
        let paint = GlyphPaint::new(gs, color_override);
        let mut target = GlyphTarget::Paint {
            pixmap,
            paint: &paint,
            clip,
        };
        match run {
            TextRun::String(text) => self.layout_text(&mut target, text, transform, gs, doc, fonts),
            TextRun::Array(array) => self.layout_tj_array(&mut target, array, transform, gs, doc, fonts),
        }
    }

    pub(crate) fn visit_text_glyphs(
        &self,
        run: TextRun<'_>,
        transform: Transform,
        gs: &GraphicsState,
        doc: &PdfDocument,
        fonts: &HashMap<String, Arc<crate::fonts::FontInfo>>,
        visitor: &mut impl FnMut(&tiny_skia::Path, Transform, Transform),
    ) -> Result<f32> {
        let mut target = GlyphTarget::Visit(visitor);
        match run {
            TextRun::String(bytes) => self.layout_text(&mut target, bytes, transform, gs, doc, fonts),
            TextRun::Array(array) => self.layout_tj_array(&mut target, array, transform, gs, doc, fonts),
        }
    }

    fn layout_text(
        &self,
        target: &mut GlyphTarget<'_>,
        text: &[u8],
        base_transform: Transform,
        gs: &GraphicsState,
        _doc: &PdfDocument,
        font_cache: &HashMap<String, Arc<crate::fonts::FontInfo>>,
    ) -> Result<f32> {
        let font_info = if let Some(font_name) = &gs.font_name {
            font_cache.get(font_name).cloned()
        } else {
            None
        };

        let placement = GlyphPlacement { base_transform, gs };

        // Convert raw PDF bytes to Unicode string using font encoding.
        // `decode_drops` is reported at the shaping call sites below, never
        // here: routing hasn't happened yet, and the CID-direct / CJK-
        // substitution paths paint fonts whose codes this decode cannot map. ~keep
        let (unicode_text, decode_drops) = self.decode_text_to_unicode(text, font_info.as_deref());
        // TRACE, not DEBUG: `render_text` runs once per Tj/TJ operator, so this
        // and the other unconditional flow-detail events below it in the
        // render_text/render_unicode_text call chain fire at content-stream-
        // operator frequency — the same "per-paint" tier as a path fill.
        // Warnings on the bounded failure/fallback branches (missing font,
        // failed CID/CFF load, …) stay at WARN since they fire only for the
        // subset of runs that actually degrade. ~keep
        tracing::trace!("Decoded PDF text for rendering");

        // Predefined CIDFont substitution path: if this font was flagged
        // at load time as an Adobe predefined CIDFont with no embedded
        // outlines (Ryumin-Light, GothicBBB-Medium, STSong-Light,
        // MHei-Medium, HYSMyeongJo-Medium, …), route the paint through
        // the bundled Droid Sans Fallback. ISO 32000-2 §9.7.5.2 requires a
        // conforming reader to materialise glyphs for these collections;
        // pre-substitution the renderer dropped every glyph to .notdef and
        // produced a blank page. Gated on `cjk-render-fallback` — when the
        // feature is off the substitution field is still populated (so the
        // metadata is observable to embedders) but no bundled font ships and
        // we fall through to the existing routing, which in practice means
        // the document still renders blank for the substituted font but the
        // rest of the page paints normally. ~keep
        #[cfg(feature = "cjk-render-fallback")]
        if let Some(ref info) = font_info {
            if let Some(collection) = info.cjk_substitution {
                tracing::trace!(
                    "Routing PDF font through CJK substitution path (collection {:?})",
                    collection
                );
                return self.render_substituted_cjk(target, text, info, collection, base_transform, gs);
            }
        }

        let pdf_font_name = gs.font_name.as_deref().unwrap_or("Helvetica");
        let raster_font = if let Some(ref info) = font_info {
            if let Some(ref embedded) = info.embedded_font_data {
                // Simple (non-Type0) TrueType subsets whose sole cmap subtable
                // is a byte-indexed table must be rendered by feeding the raw
                // PDF content bytes to the embedded cmap directly — the PDF
                // byte is the cmap input under the font's declared encoding
                // (ISO 32000-1 §9.6.6.4). Unicode shaping against these fonts
                // is unreliable: even if a space or punctuation happens to
                // share a codepoint with a cmap key, shaping for letters
                // resolves to .notdef and the system-font fallback picks up
                // unrelated glyphs. Bypass the Unicode shaping path entirely
                // for this subtype so the byte→GID route is taken for every
                // `Tj` / `TJ` call, not just the ones whose decoded Unicode
                // happens to miss the cmap.
                // Classify the embedded font's cmap tables. Computed
                // locally on every call — a cheap zero-copy `skrifa::FontRef`
                // probe; the process-wide memoisation was removed as
                // unsound under concurrency. ~keep
                let (is_byte_indexed, has_unicode_cmap) = classify_embedded_font(embedded);
                if info.subtype != "Type0" && is_byte_indexed {
                    tracing::trace!("Using embedded PDF font with byte-indexed cmap (simple TrueType subset)");
                    return self.render_cid_direct(target, text, info, embedded, 0, placement);
                }

                let cid_truetype = info.subtype == "Type0"
                    && info.cid_to_gid_map.is_some()
                    && info.cid_font_type.as_deref() == Some("CIDFontType2");
                // Unicode cmap presence does not recover codes dropped by ToUnicode. For
                // identity-encoded TrueType runs, the original CIDs still own their outlines. ~keep
                // A code that decodes to several letters (a ligature, a letter with an accent) is the
                // same case: shaping reads PDF widths by letter index, so later glyphs take later
                // codes' widths. ~keep
                let lost_identity_run = cid_truetype
                    && matches!(info.encoding, crate::fonts::Encoding::Identity)
                    && info.embedded_cid_map.is_none()
                    && (decode_drops.reason().is_some()
                        || unicode_text.chars().count() != TextCharIter::new(text, Some(info)).count());
                // An OpenType CIDFontType0 must carry a cmap (ISO 32000-1 Table 126), but its CIDs
                // resolve through the CFF (§9.7.4.2), not the Unicode cmap, but only where a code maps to a CID at
                // all: a predefined CMap without a table leaves the raw code, which is no CID. ~keep
                let cid_keyed_cff = info.subtype == "Type0" && info.cid_font_type.as_deref() == Some("CIDFontType0");
                let cid_keyed_cff = cid_keyed_cff && info.resolves_codes_to_cids();
                if has_unicode_cmap && !lost_identity_run && !cid_keyed_cff {
                    tracing::trace!("Using embedded PDF font data");
                    Some(RasterFont {
                        font_id: None,
                        font_data: Arc::clone(embedded),
                        index: 0,
                        use_cid_to_gid: false,
                    })
                } else if cid_truetype {
                    tracing::trace!("Using embedded PDF font with CIDToGIDMap (CIDFontType2)");
                    Some(RasterFont {
                        font_id: None,
                        font_data: Arc::clone(embedded),
                        index: 0,
                        use_cid_to_gid: true,
                    })
                } else if info.cff_gid_map.is_some()
                    || (info.subtype == "Type0" && info.cid_font_type.as_deref() == Some("CIDFontType0"))
                {
                    // CFF font — use direct GID rendering.
                    //
                    // For simple (non-Type0) CFF fonts the `cff_gid_map` is
                    // built at load time by
                    // [`crate::fonts::cff_encoding::parse_cff_gid_mapping_with_pdf_encoding`],
                    // which uses the PDF font dictionary's `/Encoding`
                    // (typically WinAnsi) as the byte → glyph-name source
                    // and the CFF Charset as the glyph-name → GID resolver
                    // (ISO 32000-1 §9.6.6). The subsetter's own CFF Encoding
                    // table is *not* consulted directly — sparse subsetter
                    // CFF Encoding tables would silently drop most content
                    // bytes to `.notdef` otherwise.
                    //
                    // Type0 + CIDFontType0 (CFF / OpenType-CFF): Identity-H
                    // emission means the content-stream's 2-byte codes ARE
                    // the GIDs in the CFF charset; bypass harfrust Unicode
                    // shaping (which round-trips CID→Unicode→GID through
                    // the patched cmap and can drift on CFF charset
                    // positions) and feed the raw codes to
                    // render_cid_direct (G3-h). `OutlineFace` (skrifa) handles
                    // CFF outlines for sfnt-wrapped OpenType-CFF (OTTO); raw
                    // CFF streams were already wrapped by
                    // `font_dict::wrap_cff_in_opentype` at load time. ~keep
                    tracing::trace!("Using embedded CFF PDF font with direct GID mapping");
                    Some(RasterFont {
                        font_id: None,
                        font_data: Arc::clone(embedded),
                        index: 0,
                        use_cid_to_gid: true,
                    })
                } else if info.subtype != "Type0"
                    && let Some(program) = self.type1_program(embedded)
                {
                    tracing::trace!("Using embedded Type 1 PDF font with glyph-name mapping");
                    return self.paint_codes(target, text, info, &DirectFace::Type1(&program), base_transform, gs);
                } else {
                    tracing::trace!("Embedded PDF font lacks usable cmap, falling back to system font");
                    self.load_font_data(&info.base_font)
                        .map(|(id, font_data, index)| RasterFont {
                            font_id: Some(id),
                            font_data,
                            index,
                            use_cid_to_gid: false,
                        })
                }
            } else {
                self.load_font_data(&info.base_font)
                    .map(|(id, font_data, index)| RasterFont {
                        font_id: Some(id),
                        font_data,
                        index,
                        use_cid_to_gid: false,
                    })
            }
        } else {
            self.load_font_data(pdf_font_name)
                .map(|(id, font_data, index)| RasterFont {
                    font_id: Some(id),
                    font_data,
                    index,
                    use_cid_to_gid: false,
                })
        };

        let using_bundled_latin = raster_font.is_none();
        let raster_font = raster_font.or_else(|| {
            let bold = font_info.as_deref().is_some_and(crate::fonts::FontInfo::is_bold);
            bundled_latin_face(&unicode_text, bold).map(|font_data| RasterFont {
                font_id: None,
                font_data,
                index: 0,
                use_cid_to_gid: false,
            })
        });
        if let Some(RasterFont {
            font_id,
            font_data,
            index,
            use_cid_to_gid,
        }) = raster_font
        {
            let unicode_run = UnicodeGlyphRun {
                text: &unicode_text,
                bytes: text,
                font_info: font_info.as_deref(),
                pdf_font_name,
                allow_fallback: true,
                paint_missing_glyphs: using_bundled_latin,
            };
            if use_cid_to_gid {
                // Direct CIDToGIDMap/CFF rendering — bypass harfrust, use `OutlineFace`
                // (skrifa) for glyph outlines ~keep
                match self.render_cid_direct(
                    target,
                    text,
                    font_info.as_deref().unwrap(),
                    &font_data,
                    index,
                    placement,
                ) {
                    Ok(advance) => return Ok(advance),
                    Err(error) => {
                        crate::diagnostics::diag_warn!(
                            error_code = error.telemetry_code(),
                            error_offset = ?error.telemetry_offset(),
                            "direct CID/CFF rendering failed; falling back to system font"
                        );
                        if let Some((fb_id, fallback_data, fallback_idx)) = self.load_font_data(pdf_font_name) {
                            if let Some(ref info) = font_info {
                                self.report_omitted_drops(&decode_drops, info, gs);
                            }
                            return self.render_unicode_text(
                                target,
                                UnicodeGlyphRun {
                                    allow_fallback: false,
                                    paint_missing_glyphs: false,
                                    ..unicode_run
                                },
                                Some(fb_id),
                                fallback_data,
                                fallback_idx,
                                placement,
                            );
                        }
                    }
                }
            }
            if let Some(ref info) = font_info {
                self.report_omitted_drops(&decode_drops, info, gs);
            }
            Ok(self.render_unicode_text(target, unicode_run, font_id, font_data, index, placement)?)
        } else {
            let font_name = font_info.as_ref().map(|i| i.base_font.as_str()).unwrap_or("unknown");
            Self::warn_font_not_found(font_name);
            if let Some(ref info) = font_info {
                self.report_omitted_drops(&decode_drops, info, gs);
            }
            Ok(self.render_text_fallback(target, &unicode_text, base_transform, gs)?)
        }
    }

    /// Decode raw PDF text bytes to a Unicode string based on font type.
    ///
    /// Delegates to the shared decoder with the rasterizer policy: unmapped
    /// codes are dropped (a U+FFFD has no glyph to paint) but counted in the
    /// returned tally, and presentation-form ligature code points are
    /// decomposed so the shaper passes the cluster through instead of
    /// dropping it (#331). The tally is reported only by callers that paint
    /// from the decoded string (#991) — the CID-direct and CJK-substitution
    /// paths paint from the raw codes, so a decode miss alone says nothing
    /// about what they draw.
    fn decode_text_to_unicode(&self, bytes: &[u8], font: Option<&crate::fonts::FontInfo>) -> (String, GlyphDropTally) {
        let mut undecodable = GlyphDropTally::default();
        let policy = DecodePolicy {
            preserve_unmapped: false,
            decompose_ligatures: true,
            question_mark_for_invalid: false,
        };
        if let Some(font) = font
            && let Some(text) =
                crate::fonts::unicode_decode::decode_winansi_type1_for_paint(font, bytes, policy, &mut undecodable)
        {
            return (text, undecodable);
        }
        let result = crate::fonts::unicode_decode::decode_text_to_unicode(bytes, font, policy, Some(&mut undecodable));
        (result, undecodable)
    }

    /// The advance each decoded char carries, so that a run paints the same length
    /// [`Self::measure_text_bytes`] reports: a code that decodes to several chars splits its width
    /// between them, and a code that decodes to none adds its advance to the char before it. The
    /// first value is the advance of the codes before the first decoded char. ~keep
    fn type0_char_advances(
        &self,
        bytes: &[u8],
        codes: &[(u32, usize)],
        font: &crate::fonts::FontInfo,
    ) -> (CharAdvance, Vec<CharAdvance>) {
        let mut rest = bytes;
        let mut advances = Vec::with_capacity(codes.len());
        let mut leading = CharAdvance::default();
        for &(value, length) in codes {
            let (code, tail) = rest.split_at(length.min(rest.len()));
            rest = tail;
            let cid = font.code_to_cid(value);
            let width = font.get_glyph_width(cid);
            let w1y = font.get_vertical_metrics(cid).w1y;
            let takes_word_space = usize::from((value, length) == (32, 1));
            let chars = self.decode_text_to_unicode(code, Some(font)).0.chars().count();
            if chars == 0 {
                // The gap follows the char before it, so the next char starts where its code does. ~keep
                let pending = advances.last_mut().unwrap_or(&mut leading);
                pending.width += width;
                pending.w1y += w1y;
                pending.codes += 1;
                pending.word_spaces += takes_word_space;
                continue;
            }
            let share = 1.0 / chars as f32;
            let first = advances.len();
            advances.resize(
                first + chars,
                CharAdvance {
                    cid,
                    width: width * share,
                    w1y: w1y * share,
                    ..CharAdvance::default()
                },
            );
            let last = &mut advances[first + chars - 1];
            last.codes += 1;
            last.word_spaces += takes_word_space;
        }
        (leading, advances)
    }

    /// Measure-only: compute the horizontal advance of a Tj text string
    /// without painting any glyphs.
    ///
    /// Used by the operator loop when a text-showing operator falls inside an
    /// excluded OCG scope: glyphs must not be rasterised, but the text matrix
    /// still needs to advance so that any subsequent visible text in the same
    /// BT/ET block paints at the correct X position.
    ///
    /// Implements the PDF text advance formula `tx = ((w0 * Tfs) + Tc + Tw) * Th`
    /// per ISO 32000-1 §9.4.4, summing across the source-character widths exposed
    /// by [`crate::fonts::FontInfo::get_glyph_width`].
    pub fn measure_text(
        &self,
        text: &[u8],
        gs: &GraphicsState,
        font_cache: &HashMap<String, Arc<crate::fonts::FontInfo>>,
    ) -> f32 {
        let font_info = gs.font_name.as_ref().and_then(|n| font_cache.get(n).cloned());
        measure_text_bytes(text, gs, font_info.as_deref())
    }

    /// Measure-only: compute the total advance of a TJ array along the
    /// active writing axis (x for WMode 0, y for WMode 1), without
    /// painting any glyphs.
    pub fn measure_tj_array(
        &self,
        array: &[TextElement],
        gs: &GraphicsState,
        font_cache: &HashMap<String, Arc<crate::fonts::FontInfo>>,
    ) -> f32 {
        let font_info = gs.font_name.as_ref().and_then(|n| font_cache.get(n).cloned());
        let mut total: f32 = 0.0;
        for element in array {
            match element {
                TextElement::String(text) => {
                    total += measure_text_bytes(text, gs, font_info.as_deref());
                }
                TextElement::Offset(offset) => {
                    // PDF numeric offsets in a TJ array shift the cursor by
                    // -offset/1000 * font_size along the active writing
                    // axis. The axis swap is applied by the caller via
                    // advance_text_matrix; here we just accumulate the
                    // scalar magnitude. ~keep
                    let shift = tj_offset_shift(*offset, gs);
                    total += shift;
                }
            }
        }
        total
    }

    fn layout_tj_array(
        &self,
        target: &mut GlyphTarget<'_>,
        array: &[TextElement],
        base_transform: Transform,
        gs: &GraphicsState,
        doc: &PdfDocument,
        font_cache: &HashMap<String, Arc<crate::fonts::FontInfo>>,
    ) -> Result<f32> {
        let mut current_gs = gs.clone();
        let mut total_advance: f32 = 0.0;

        for element in array {
            match element {
                TextElement::String(text) => {
                    let advance = self.layout_text(target, text, base_transform, &current_gs, doc, font_cache)?;
                    current_gs.advance_text_matrix(advance);
                    total_advance += advance;
                }
                TextElement::Offset(offset) => {
                    let shift = tj_offset_shift(*offset, &current_gs);
                    current_gs.advance_text_matrix(shift);
                    total_advance += shift;
                }
            }
        }
        Ok(total_advance)
    }

    /// Find and load font data from system. Returns a `fontdb::ID` alongside
    /// the `Arc`-wrapped bytes so callers can look up the parsed-face cache.
    fn load_font_data(&self, pdf_font_name: &str) -> Option<(fontdb::ID, Arc<Vec<u8>>, u32)> {
        // Strip subset prefix (e.g., "ABCDEF+FontName" -> "FontName") ~keep
        let clean_name = if let Some(plus_idx) = pdf_font_name.find('+') {
            &pdf_font_name[plus_idx + 1..]
        } else {
            pdf_font_name
        };

        let is_cjk_probability = clean_name.contains("GB2312")
            || clean_name.contains("Identity")
            || clean_name.contains("楷体")
            || clean_name.contains("æ¥·ä½")
            || clean_name.contains("宋体")
            || clean_name.contains("å®\u{008b}ä½")
            || clean_name.contains("黑体")
            || clean_name.contains("é»\u{0091}ä½")
            || clean_name.contains("FangSong")
            || clean_name.contains("SimSun")
            || clean_name.contains("SimHei")
            || clean_name.contains("KaiTi")
            || pdf_font_name == "F1";

        let final_name = if clean_name.contains("楷体") || clean_name.contains("æ¥·ä½") || clean_name.contains("KaiTi")
        {
            "KaiTi"
        } else if clean_name.contains("宋体") || clean_name.contains("å®\u{008b}ä½") || clean_name.contains("SimSun")
        {
            "SimSun"
        } else if clean_name.contains("黑体") || clean_name.contains("é»\u{0091}ä½") || clean_name.contains("SimHei")
        {
            "SimHei"
        } else {
            clean_name
        };

        let mut variants = vec![final_name.to_string()];

        // URW/TeX font mappings to URW base35 system fonts ~keep
        if clean_name.contains("URWPalladioL") || clean_name.contains("Palatino") {
            variants.insert(0, "P052".to_string());
            variants.push("Palatino Linotype".to_string());
            variants.push("TeX Gyre Pagella".to_string());
        } else if clean_name.contains("NimbusRomNo9L") || clean_name.contains("NimbusRoman") {
            variants.insert(0, "Nimbus Roman".to_string());
            variants.push("Times New Roman".to_string());
        } else if clean_name.contains("NimbusSanL") || clean_name.contains("NimbusSans") {
            variants.insert(0, "Nimbus Sans".to_string());
            variants.push("Arial".to_string());
        } else if clean_name.contains("NimbusMonL") || clean_name.contains("NimbusMono") {
            variants.insert(0, "Nimbus Mono PS".to_string());
            variants.push("Courier New".to_string());
        } else if clean_name.contains("CMSS") || clean_name.contains("CMR") || clean_name.contains("CMBX") {
            variants.push("Latin Modern Roman".to_string());
            variants.push("Computer Modern".to_string());
        } else if clean_name.contains("URWBookmanL") || clean_name.contains("Bookman") {
            variants.insert(0, "Bookman URW".to_string());
        } else if clean_name.contains("CenturySchL") || clean_name.contains("NewCentury") {
            variants.insert(0, "C059".to_string());
        } else if clean_name.contains("URWChanceryL") || clean_name.contains("Chancery") {
            variants.insert(0, "Z003".to_string());
        }

        if is_cjk_probability {
            variants.push("Noto Sans CJK SC".to_string());
            variants.push("Noto Serif CJK SC".to_string());
            variants.push("WenQuanYi Micro Hei".to_string());
            variants.push("Droid Sans Fallback".to_string());
        }

        let is_serif = clean_name.contains("Roman")
            || clean_name.contains("Serif")
            || clean_name.contains("Times")
            || clean_name.contains("Palladio")
            || clean_name.contains("Palatino")
            || clean_name.contains("Bookman")
            || clean_name.contains("Garamond")
            || clean_name.contains("Century")
            || clean_name.contains("Georgia")
            || clean_name.contains("CMR")
            || clean_name.contains("CMBX")
            || clean_name.contains("CMTI");
        if is_serif {
            variants.push("Times New Roman".to_string());
            variants.push("Liberation Serif".to_string());
            variants.push("DejaVu Serif".to_string());
        }
        variants.push("Arial".to_string());
        variants.push("Helvetica".to_string());
        variants.push("Liberation Sans".to_string());
        variants.push("DejaVu Sans".to_string());
        variants.push("Noto Sans".to_string());
        variants.push("FreeSans".to_string());

        let weight = if pdf_font_name.contains("Bold") || pdf_font_name.contains("Black") {
            fontdb::Weight::BOLD
        } else {
            fontdb::Weight::NORMAL
        };

        let style = if pdf_font_name.contains("Italic") || pdf_font_name.contains("Oblique") {
            fontdb::Style::Italic
        } else {
            fontdb::Style::Normal
        };

        for variant in variants {
            let families = [
                fontdb::Family::Name(&variant),
                fontdb::Family::Serif,
                fontdb::Family::SansSerif,
            ];
            let query = fontdb::Query {
                families: &families,
                weight,
                stretch: fontdb::Stretch::Normal,
                style,
            };

            if let Some(id) = self.font_db().query(&query) {
                if let Some((arc_data, index)) = cached_font_bytes(id, self.font_db()) {
                    tracing::trace!("Matched system font: index={}, size={} bytes", index, arc_data.len());
                    return Some((id, arc_data, index));
                }
            }
        }
        tracing::trace!("No system font matched after trying all fallback variants");
        None
    }

    /// Access the font database, building it on first use.
    fn font_db(&self) -> &fontdb::Database {
        self.fontdb.get_or_init(self.load_fontdb)
    }

    /// Render Unicode text using shaped glyphs.
    /// Returns the total horizontal advance in PDF points.
    fn render_unicode_text(
        &self,
        target: &mut GlyphTarget<'_>,
        run: UnicodeGlyphRun<'_>,
        font_id: Option<fontdb::ID>,
        font_data: Arc<Vec<u8>>,
        index: u32,
        placement: GlyphPlacement<'_>,
    ) -> Result<f32> {
        let UnicodeGlyphRun {
            text,
            bytes,
            font_info,
            pdf_font_name,
            allow_fallback,
            paint_missing_glyphs,
        } = run;
        let GlyphPlacement { base_transform, gs } = placement;
        let font_size = gs.font_size;
        let h_scale = gs.horizontal_scaling / 100.0;

        // 1. Resolve faces — prefer process-wide cache to avoid re-parsing font tables
        //    on every text segment.  Embedded fonts (font_id == None) are not cached
        //    because they are unique per-PDF and typically only rendered once. ~keep
        let cached_arc: Option<Arc<CachedFace>> =
            font_id.and_then(|id| cached_face((self.bundled_only, id, index), Arc::clone(&font_data)));

        // `FontRef` and the outline/charmap views are cheap table-directory
        // parses, so they are built here in both branches rather than stored.
        // Only the `harfrust::Font` shaping state is expensive, and the cache
        // holds that. ~keep
        // Only the embedded-font branch needs this; a cached system font already
        // carries `hmtx`, and computing it here would cost an extra parse on the
        // hot path. ~keep
        let local_outline_bytes: std::borrow::Cow<'_, [u8]>;

        let shaping_font: harfrust::Font;
        let outline_face: OutlineFace<'_>;
        let units_per_em: f32;

        if let Some(ref c) = cached_arc {
            shaping_font = c.shaping_font.clone();
            outline_face = c.outline_face();
            units_per_em = c.units_per_em;
        } else {
            let font_opt = FontRef::from_index(&font_data, index)
                .ok()
                .and_then(|_| build_shaping_font(&font_data, index));
            if font_opt.is_none() {
                if allow_fallback {
                    Self::warn_invalid_embedded_font(pdf_font_name);
                    if let Some((fb_id, fallback_data, fallback_index)) = self.load_font_data(pdf_font_name) {
                        return self.render_unicode_text(
                            target,
                            UnicodeGlyphRun {
                                allow_fallback: false,
                                paint_missing_glyphs: false,
                                ..run
                            },
                            Some(fb_id),
                            fallback_data,
                            fallback_index,
                            placement,
                        );
                    }
                }
                return self.render_text_fallback(target, text, base_transform, gs);
            }
            shaping_font = font_opt.unwrap();
            local_outline_bytes = outlineable_font_bytes(&font_data, index);
            let Some(face) = OutlineFace::new(&local_outline_bytes, index) else {
                return Err(Error::InvalidPdf(format!("Failed to parse font: {}", pdf_font_name)));
            };
            units_per_em = face.units_per_em();
            outline_face = face;
        }

        let mut buffer = harfrust::Buffer::new();
        buffer.push_str(text);

        // Explicitly set script and direction for better CJK shaping ~keep
        if text.chars().any(|c| (c as u32) >= 0x4E00 && (c as u32) <= 0x9FFF) {
            if let Some(script) = harfrust::Script::from_iso15924_tag(harfrust::Tag::new(b"Hani")) {
                buffer.set_script(Some(script));
            }
        }
        buffer.set_direction(harfrust::Direction::LeftToRight);
        // Fill in any still-unset segment properties (script for non-CJK,
        // language) so the shaper picks the right GSUB/GPOS rules. The
        // explicit direction and CJK script set above are preserved. ~keep
        buffer.guess_segment_properties();

        // Direction is set above, so `shape` has nothing to reject; if it ever
        // does, the text is drawn by the fallback rather than dropped. ~keep
        if let Err(err) = harfrust::shape(
            &harfrust::ShaperFont::new(&shaping_font),
            &mut buffer,
            harfrust::ShapeOptions::new(),
        ) {
            crate::diagnostics::diag_warn!(
                target: "xberg_native_pdf::fonts",
                operation = "shape_text",
                error_code = "shape_rejected",
                error = %err,
                "text shaping was rejected; using fallback text rendering"
            );
            return self.render_text_fallback(target, text, base_transform, gs);
        }
        let info = buffer.glyph_infos();
        let pos = buffer.glyph_positions();

        let scale = font_size / units_per_em;
        tracing::trace!(
            "render_unicode_text: units_per_em={}, font_size={}, scale={}",
            units_per_em,
            font_size,
            scale
        );

        let text_transform = Transform::from_row(
            gs.text_matrix.a,
            gs.text_matrix.b,
            gs.text_matrix.c,
            gs.text_matrix.d,
            gs.text_matrix.e,
            gs.text_matrix.f,
        );
        // Transform from text space to pixel space: P_pixel = base_transform * text_transform * P_text
        // ~keep
        let combined_base = base_transform.pre_concat(text_transform);

        let mut x_cursor: f32 = 0.0;
        // y_cursor tracks the cursor along the y-axis. It stays at 0 in
        // horizontal mode (the default) and accumulates `w1y*font_size/1000`
        // per glyph when WMode 1 is active. Single cursor variable keeps the
        // hot loop simple — the branch on `gs.text_wmode` only flips which
        // axis receives the advance and how the glyph is positioned
        // relative to its horizontal origin. ~keep
        let mut y_cursor: f32 = 0.0;
        // A glyph that paints nothing here still advances the cursor, leaving
        // a gap indistinguishable from whitespace (#991). ~keep
        let mut unicode_dropped = GlyphDropTally::default();
        let mut last_fallback_cluster: Option<usize> = None;
        let wmode = gs.text_wmode;
        // Pre-resolve CIDs for Type0 fonts. Must use the decode's own
        // segmentation (`char_codes_with_len`, variable-width for UTF-8 CMaps) —
        // `TextCharIter` would segment UTF-8 codes differently and every
        // `char_idx` lookup below would read the wrong CID/width.
        //
        // GH #1631: a Type0 font maps character codes to CIDs through a
        // CMap, and CIDs to width/glyph metrics through /W + /DW — two
        // distinct steps. `char_codes_with_len` yields raw character codes; each one
        // must go through `code_to_cid` before it is a CID. Skipping that
        // step (using the raw code directly) is exactly the defect this
        // fixes: it is only coincidentally correct for Identity-H/V, where
        // CID == code by definition. ~keep
        let type0 = font_info.filter(|info| info.subtype == "Type0");
        let codes: Vec<(u32, usize)> = type0.map_or_else(Vec::new, |info| char_codes_with_len(bytes, info));
        let (leading, type0_advances) =
            type0.map_or_else(Default::default, |info| self.type0_char_advances(bytes, &codes, info));
        // Codes before the first decoded char move the cursor before that char is painted. ~keep
        let lead_spacing = gs.char_space * leading.codes as f32 + gs.word_space * leading.word_spaces as f32;
        if wmode == 0 {
            x_cursor = leading.width * font_size / 1000.0 + lead_spacing;
        } else {
            y_cursor = leading.w1y * font_size / 1000.0 + lead_spacing;
        }

        // Build mapping from Unicode byte offset → character index for correct CID lookup.
        // Rustybuzz clusters are byte offsets into the Unicode string, but we need
        // the character index to map to the corresponding CID. ~keep
        let cluster_to_char_idx: HashMap<usize, usize> = text
            .char_indices()
            .enumerate()
            .map(|(char_idx, (byte_offset, _))| (byte_offset, char_idx))
            .collect();

        for i in 0..info.len() {
            let glyph_id = info[i].glyph_id;
            let cluster = info[i].cluster as usize;

            let char_at_pos = text[cluster..].chars().next().unwrap_or(' ');

            let char_idx = cluster_to_char_idx.get(&cluster).copied().unwrap_or(0);

            // Determine how many *source* characters this glyph represents.
            // For normal 1:1 glyphs, cluster_chars == 1. For shaped
            // ligatures like the "ffi" glyph (#331 R2), one glyph covers
            // multiple characters and harfrust reports them with the
            // same cluster index on every glyph of the cluster. Since we
            // advance the output cursor by the sum of the PDF-declared
            // widths of the *source* characters (per PDF §9.2.4 text-
            // showing advance), we must add the widths of every source
            // character in the ligature cluster to the cursor, not just
            // the first character's width. Otherwise a ligature glyph
            // draws wide but only advances by one character's worth, and
            // subsequent glyphs overwrite the tail of the ligature —
            // exactly the `Efficient` → `Effi ert` symptom reported in
            // #331 on arxiv-style LaTeX-embedded fonts. ~keep
            let next_cluster_byte: usize = info.get(i + 1).map(|n| n.cluster as usize).unwrap_or(text.len());
            let cluster_chars: usize = text[cluster..next_cluster_byte.min(text.len())].chars().count().max(1);

            // PDF Spec: tx = ((w0 * Tfs) + Tc + Tw) * Th
            // Priority:
            // 1. Explicit /W or /DW from FontInfo (in 1000ths of em),
            //    summed across every source character in the cluster
            //    so ligatures advance by the full cluster's width.
            // 2. Shaped advance from harfrust (fallback, already
            //    reflects the ligature's real width because it comes
            //    from the font's horizontal metrics table). ~keep
            let pdf_width = if let Some(font_info_ref) = font_info {
                let mut sum = 0.0_f32;
                for idx in char_idx..char_idx + cluster_chars {
                    sum += if font_info_ref.subtype == "Type0" {
                        type0_advances
                            .get(idx)
                            .map_or_else(|| font_info_ref.get_glyph_width(0), |advance| advance.width)
                    } else {
                        font_info_ref.get_glyph_width(*bytes.get(idx).unwrap_or(&0) as u16)
                    };
                }
                sum
            } else {
                pos[i].x_advance as f32 / units_per_em * 1000.0
            };

            // Tc follows every code, and Tw only the single-byte code 32 whatever it decodes to
            // (ISO 32000-1:2008 §9.3.3). Simple fonts have one byte per char. ~keep
            let spacing: f32 = if type0.is_some() {
                type0_advances
                    .iter()
                    .skip(char_idx)
                    .take(cluster_chars)
                    .map(|a| gs.char_space * a.codes as f32 + gs.word_space * a.word_spaces as f32)
                    .sum()
            } else if char_at_pos == ' ' {
                gs.char_space + gs.word_space
            } else {
                gs.char_space
            };
            let x_advance = pdf_width * font_size / 1000.0;
            let x_offset = pos[i].x_offset as f32 / units_per_em * font_size;
            let y_offset = pos[i].y_offset as f32 / units_per_em * font_size;

            let mut x_advance_override: Option<f32> = None;

            // Resolve vertical-mode displacement and origin offset once per
            // glyph. Horizontal mode: y_step = 0, paint_origin_dx/dy = 0 —
            // the same code path as before. Vertical mode: y_step =
            // w1y*Tfs/1000 (typically -font_size), and (paint_origin_dx,
            // paint_origin_dy) shifts the glyph so its vertical origin
            // (v_x, v_y) lands at the current cursor.
            //
            // For composite (Type0) vertical text the per-glyph metrics
            // come from /W2 + /DW2. Simple fonts in vertical mode are not
            // a real-world case but the helper still produces spec-default
            // metrics, keeping the math safe. ~keep
            let (y_step, paint_origin_dx, paint_origin_dy) = if wmode == 1 {
                if let Some(font_info_ref) = font_info {
                    // Sum w1y across the source-character cluster, matching the
                    // horizontal path's `pdf_width` accumulation. Use the
                    // primary glyph's vertical-origin offset (v_x, v_y) for
                    // painting — clusters share a single origin per spec. ~keep
                    let mut w1y_sum = 0.0_f32;
                    let mut head_v_x = 0.0_f32;
                    let mut head_v_y = 0.0_f32;
                    for k in 0..cluster_chars {
                        let idx = char_idx + k;
                        let advance = type0_advances.get(idx);
                        let cid = if font_info_ref.subtype == "Type0" {
                            advance.map_or(0, |a| a.cid)
                        } else {
                            *bytes.get(idx).unwrap_or(&0) as u16
                        };
                        let m = font_info_ref.get_vertical_metrics(cid);
                        w1y_sum += advance.map_or(m.w1y, |a| a.w1y);
                        if k == 0 {
                            head_v_x = m.v_x;
                            head_v_y = m.v_y;
                        }
                    }
                    let y_advance_v = w1y_sum * font_size / 1000.0;
                    let dx = -head_v_x * font_size / 1000.0;
                    let dy = -head_v_y * font_size / 1000.0;
                    (y_advance_v, dx, dy)
                } else {
                    // No FontInfo + vertical mode: spec defaults (-1000, 500, 880). ~keep
                    let m = crate::fonts::VerticalMetrics::SPEC_DEFAULT;
                    (
                        m.w1y * font_size / 1000.0,
                        -m.v_x * font_size / 1000.0,
                        -m.v_y * font_size / 1000.0,
                    )
                }
            } else {
                (0.0, 0.0, 0.0)
            };

            let mut pb = PathBuilder::new();
            let mut builder = SkiaOutlineBuilder(&mut pb);
            let mut has_outline = outline_face
                .outline_glyph(GlyphId::new(glyph_id), &mut builder)
                .is_some();

            if has_outline && glyph_id != 0 {
                if let Some(path) = pb.finish() {
                    // Vertical mode shifts the glyph by (-v_x, -v_y) so its
                    // vertical origin lands at the current cursor, and uses
                    // y_cursor in place of the y=0 baseline. text_rise (Ts)
                    // continues to offset perpendicular to the writing axis
                    // per §9.3.5 — horizontal in vertical mode. ~keep
                    let (rise_x, rise_y) = if wmode == 0 {
                        (0.0, gs.text_rise)
                    } else {
                        (gs.text_rise, 0.0)
                    };
                    let px = (x_cursor + x_offset + paint_origin_dx) * h_scale + rise_x;
                    let py = y_cursor + y_offset + paint_origin_dy + rise_y;
                    let glyph_transform = combined_base.pre_translate(px, py).pre_scale(scale * h_scale, scale);

                    self.place_glyph(target, &path, glyph_transform, base_transform);
                }
            } else {
                // FALLBACK PATH: If primary font fails, use the cluster offset to find the original character
                // char_at_pos already retrieved above using byte offset ~keep

                // Skip empty glyphs for spaces — advance along the active
                // writing axis (x in horizontal mode, y in vertical mode). ~keep
                if char_at_pos.is_whitespace() {
                    if wmode == 0 {
                        x_cursor += x_advance + spacing;
                    } else {
                        y_cursor += y_step + spacing;
                    }
                    continue;
                }

                // IMPORTANT: Only render fallback character ONCE per cluster ~keep
                if last_fallback_cluster == Some(cluster) {
                    if wmode == 0 {
                        x_cursor += x_advance;
                    } else {
                        y_cursor += y_step;
                    }
                    continue;
                }
                last_fallback_cluster = Some(cluster);
                if paint_missing_glyphs && glyph_id == 0 {
                    has_outline = false;
                }

                let (rise_x, rise_y) = if wmode == 0 {
                    (0.0, gs.text_rise)
                } else {
                    (gs.text_rise, 0.0)
                };
                let glyph_origin = combined_base.pre_translate(
                    (x_cursor + x_offset + paint_origin_dx) * h_scale + rise_x,
                    y_cursor + y_offset + paint_origin_dy + rise_y,
                );
                let mut fallback_painted = false;

                // Try to find character in fallback CJK fonts.
                // get_cjk_fallback_cached() hits a process-wide OnceLock after the
                // first call — no fontdb queries or font clones on subsequent glyphs. ~keep
                if let Some((cjk_id, cjk_arc, cjk_index)) = get_cjk_fallback_cached(self.font_db(), self.bundled_only)
                    && let Some(cjk_cached) = cached_face((self.bundled_only, cjk_id, cjk_index), cjk_arc)
                {
                    let cjk_face = cjk_cached.outline_face();
                    if let Some((cjk_glyph_id, cjk_path)) = character_outline(&cjk_face, char_at_pos) {
                        let cjk_scale = font_size / cjk_cached.units_per_em;
                        let cjk_transform = glyph_origin.pre_scale(cjk_scale * h_scale, cjk_scale);
                        self.place_glyph(target, &cjk_path, cjk_transform, base_transform);
                        has_outline = true;
                        fallback_painted = true;

                        if let Some(adv) = cjk_face.glyph_hor_advance(cjk_glyph_id)
                            && (!paint_missing_glyphs || font_info.is_none())
                        {
                            x_advance_override = Some(adv / cjk_cached.units_per_em * font_size);
                        }
                    }
                }

                // A substitute font (one with a database ID) stands in for the font the PDF names,
                // so a character it does not map is still text of the page. An embedded font is the
                // font the PDF names, and what it does not map stays blank.
                // `char_at_pos` is the first character of the cluster, so a later glyph of it, such as
                // a missing combining mark, must not draw that character again. ~keep
                let starts_cluster = i == 0 || info[i - 1].cluster != info[i].cluster;
                if !fallback_painted
                    && starts_cluster
                    && glyph_id == 0
                    && font_id.is_some()
                    && let Some(latin) =
                        bundled_latin_fallback_face(font_info.is_some_and(crate::fonts::FontInfo::is_bold))
                {
                    let latin_face = latin.outline_face();
                    if let Some((latin_glyph_id, latin_path)) = character_outline(&latin_face, char_at_pos) {
                        let latin_scale = font_size / latin.units_per_em;
                        let latin_transform = glyph_origin.pre_scale(latin_scale * h_scale, latin_scale);
                        self.place_glyph(target, &latin_path, latin_transform, base_transform);
                        has_outline = true;

                        if font_info.is_none() {
                            x_advance_override = latin_face
                                .glyph_hor_advance(latin_glyph_id)
                                .map(|advance| advance * latin_scale);
                        }
                    }
                }

                if !has_outline {
                    if paint_missing_glyphs && glyph_id == 0 {
                        if let Some(path) = pb.finish() {
                            let transform = glyph_origin.pre_scale(scale * h_scale, scale);
                            self.place_glyph(target, &path, transform, base_transform);
                        }
                    }
                    let reason = if glyph_id == 0 {
                        "not mapped by font or CJK fallback"
                    } else {
                        "no outline in font or CJK fallback"
                    };
                    unicode_dropped.record(reason, char_at_pos as u32, glyph_id);
                }
            }

            // Advance cursor in text space per ISO 32000-1:2008 §9.4.4.
            // Horizontal mode: tx = ((w0 * Tfs) + Tc + Tw) * Th
            // Vertical mode:  ty = (w1y * Tfs) + Tc + Tw (Tw applied at the
            // space CID just as in horizontal mode).
            // x_advance / y_step already include w0*Tfs / w1y*Tfs. ~keep
            if wmode == 0 {
                x_cursor += x_advance_override.unwrap_or(x_advance);
                x_cursor += spacing;
            } else {
                y_cursor += y_step;
                y_cursor += spacing;
            }
        }

        let base_font = font_info.map(|f| f.base_font.as_str()).unwrap_or("<system fallback>");
        if !drop_tally_is_expected(gs, base_font) {
            self.record_type0_ink_loss(&unicode_dropped, font_info);
            self.report_drops(&unicode_dropped, base_font);
        }

        // Return the magnitude of the accumulated advance along the active
        // writing axis. Callers that drive the text matrix forward consume
        // this as a scalar; in vertical mode the cursor advances in y but
        // the magnitude is identically meaningful to the matrix-update
        // helper (which itself handles the axis swap). ~keep
        Ok(if wmode == 0 { x_cursor * h_scale } else { y_cursor })
    }
    /// Render text using direct CID-to-GID mapping, bypassing harfrust shaping.
    /// Used for CID subset fonts that have embedded data but no usable Unicode cmap.
    /// Per PDF spec section 9.7.4, CIDToGIDMap maps CIDs to glyph indices in the TrueType font.
    fn render_cid_direct(
        &self,
        target: &mut GlyphTarget<'_>,
        bytes: &[u8],
        font_info: &crate::fonts::FontInfo,
        font_data: &[u8],
        index: u32,
        placement: GlyphPlacement<'_>,
    ) -> Result<f32> {
        let GlyphPlacement { base_transform, gs } = placement;
        let font_bytes = outlineable_font_bytes(font_data, index);
        let face = OutlineFace::new(&font_bytes, index)
            .ok_or_else(|| Error::InvalidPdf("Failed to parse embedded font".to_string()))?;
        self.paint_codes(target, bytes, font_info, &DirectFace::Sfnt(&face), base_transform, gs)
    }

    /// Paint each character code of `bytes` from `face`'s outline for it,
    /// advancing by the PDF's own widths.
    fn paint_codes(
        &self,
        target: &mut GlyphTarget<'_>,
        bytes: &[u8],
        font_info: &crate::fonts::FontInfo,
        face: &DirectFace<'_, '_>,
        base_transform: Transform,
        gs: &GraphicsState,
    ) -> Result<f32> {
        let font_size = gs.font_size;
        let h_scale = gs.horizontal_scaling / 100.0;
        let scale = font_size / face.units_per_em();

        let text_transform = Transform::from_row(
            gs.text_matrix.a,
            gs.text_matrix.b,
            gs.text_matrix.c,
            gs.text_matrix.d,
            gs.text_matrix.e,
            gs.text_matrix.f,
        );
        let combined_base = base_transform.pre_concat(text_transform);

        let mut x_cursor: f32 = 0.0;
        let mut y_cursor: f32 = 0.0;
        let wmode = gs.text_wmode;
        // A glyph that paints nothing while the cursor still advances leaves an
        // invisible gap, and a caller cannot tell that from real whitespace
        // (#991). Counted per run, reported once per font, so a broken font is
        // visible without one line per glyph. ~keep
        let mut dropped = GlyphDropTally::default();

        for (char_code, bytes_consumed) in char_codes_with_len(bytes, font_info) {
            // Map character code to GID based on font type:
            // - Type0 (CID-keyed) without CIDToGIDMap → CID is GID
            //   (Identity-H/Identity-V emission, the case our writer
            //   uses for CFF subsets re-embedded with a synthesised
            //   cmap). The cff_gid_map only applies when the font is
            //   a SIMPLE Type1/CFF font — i.e. `subtype != "Type0"`.
            // - CIDFontType2: CIDToGIDMap maps CID → GID.
            // - CFF simple font (Type1, non-Type0): cff_gid_map maps
            //   byte → GID.
            // - Simple TrueType: consult the embedded font's cmap
            //   directly (the PDF content byte is the cmap input
            //   under the font's declared encoding; ISO 32000-1
            //   §9.6.6.4).
            // - Simple Type 1 program: by glyph name (`type1_glyph`).
            // - Default: identity mapping. ~keep
            // The content code is a CID only under an identity CMap; a predefined
            // one (UniCNS-UCS2-H, ...) maps code to CID first (§9.7.6). ~keep
            let cid = font_info.code_to_cid_if_type0(char_code);
            let gid = if font_info.subtype == "Type0" {
                match &font_info.cid_to_gid_map {
                    Some(crate::fonts::CIDToGIDMap::Identity) => cid,
                    Some(crate::fonts::CIDToGIDMap::Explicit(map)) => *map.get(cid as usize).unwrap_or(&0),
                    // A CID-keyed CFF resolves CIDs through its charset (§9.7.4.2), so a CID the charset
                    // lacks has no glyph; only a font without a charset map takes the CID as the GID. ~keep
                    None => match &font_info.cff_cid_to_gid {
                        Some(charset) => charset.get(&cid).copied().unwrap_or(0),
                        None => cid,
                    },
                }
            } else if let Some(cff_map) = &font_info.cff_gid_map {
                *cff_map.get(&(char_code as u8)).unwrap_or(&0)
            } else if font_info.cid_to_gid_map.is_none() {
                face.simple_glyph(font_info, char_code as u8)
            } else {
                match &font_info.cid_to_gid_map {
                    Some(crate::fonts::CIDToGIDMap::Identity) => char_code as u16,
                    Some(crate::fonts::CIDToGIDMap::Explicit(map)) => *map.get(char_code as usize).unwrap_or(&0),
                    None => char_code as u16,
                }
            };

            // Get width from PDF metrics (horizontal) and vertical advance
            // + origin offset (vertical mode). Both lookups read from
            // FontInfo's hot caches; the vertical lookup is only consulted
            // when wmode==1, keeping the horizontal fast path unchanged. ~keep
            let pdf_width = font_info.get_glyph_width(cid);
            let x_advance = pdf_width * font_size / 1000.0;
            let (y_step, paint_origin_dx, paint_origin_dy) = if wmode == 1 {
                let m = font_info.get_vertical_metrics(cid);
                (
                    m.w1y * font_size / 1000.0,
                    -m.v_x * font_size / 1000.0,
                    -m.v_y * font_size / 1000.0,
                )
            } else {
                (0.0, 0.0, 0.0)
            };

            // Get Unicode character for space/word-space detection.
            // Use '\0' as the sentinel for "no mapping" so that bytes without a
            // Unicode entry (e.g. ligatures and accented chars in symbolic TrueType
            // fonts that use the Mac Roman cmap path) are not silently treated as
            // spaces and dropped from the rendered output. ~keep
            let char_at_pos = font_info.with_char_to_unicode(char_code, |mapped| {
                mapped.and_then(|s| s.chars().next()).unwrap_or('\0')
            });

            if gid == 0 && !char_at_pos.is_whitespace() {
                dropped.record("no glyph id", char_code, u32::from(gid));
            }
            // GH#1632: paint decided by whether there is an outline to draw,
            // NOT by what character the code is inferred to represent. For a
            // byte-indexed font with no /Encoding that inference is the GID
            // reverse-mapped through the font's own (1, 0) subtable and read as
            // ASCII/Mac Roman -- private glyph ordering read as an encoding it
            // never expressed. When it landed on whitespace (0x09-0x0D, 0x20,
            // or 0xCA -> U+00A0) a perfectly good outline was discarded while
            // the advance still ran. A genuine space needs no special case: its
            // glyph has no outline, so `outline_glyph` returns None below. ~keep
            if gid != 0 {
                let mut pb = PathBuilder::new();
                let mut builder = SkiaOutlineBuilder(&mut pb);
                // Outlined once: `outline_glyph` appends to the builder,
                // so calling it twice would draw the glyph twice. ~keep
                let outlined = face.outline_glyph(GlyphId::from(gid), &mut builder).is_some();
                // A genuine space legitimately has no outline; reporting it as
                // dropped would bury the real misses in false positives. ~keep
                if !outlined && !char_at_pos.is_whitespace() {
                    dropped.record("no outline", char_code, u32::from(gid));
                }
                if outlined {
                    if let Some(path) = pb.finish() {
                        let (rise_x, rise_y) = if wmode == 0 {
                            (0.0, gs.text_rise)
                        } else {
                            (gs.text_rise, 0.0)
                        };
                        let px = (x_cursor + paint_origin_dx) * h_scale + rise_x;
                        let py = y_cursor + paint_origin_dy + rise_y;
                        let glyph_transform = combined_base.pre_translate(px, py).pre_scale(scale * h_scale, scale);
                        self.place_glyph(target, &path, glyph_transform, base_transform);
                    }
                }
            }

            // Per ISO 32000-1:2008 §9.3.3, Tw applies only to the
            // single-byte character code 32 — a 2-byte CID 32 (0x0020)
            // under Identity-H/V or another multi-byte CMap must not
            // take Tw. ~keep
            let word_space_eligible = bytes_consumed == 1 && char_code == 32;
            if wmode == 0 {
                x_cursor += x_advance + gs.char_space;
                if word_space_eligible {
                    x_cursor += gs.word_space;
                }
            } else {
                y_cursor += y_step + gs.char_space;
                if word_space_eligible {
                    y_cursor += gs.word_space;
                }
            }
        }
        if !drop_tally_is_expected(gs, &font_info.base_font) {
            self.record_type0_ink_loss(&dropped, Some(font_info));
            self.report_drops(&dropped, &font_info.base_font);
        }

        Ok(if wmode == 0 { x_cursor * h_scale } else { y_cursor })
    }

    /// Paint a Tj / TJ string for an Adobe predefined CIDFont whose source
    /// PDF doesn't embed glyph outlines (ISO 32000-2 §9.7.5.2 — Ryumin-Light,
    /// GothicBBB-Medium, STSong-Light, MHei-Medium, HYSMyeongJo-Medium, …).
    ///
    /// Routes each CID through the appropriate Adobe character-collection
    /// table to a Unicode code point, then through Droid Sans Fallback's
    /// Unicode `cmap` to a glyph_id, then paints the outline. Advance widths
    /// come from the PDF's own metrics (`/W`, `/DW`) so the layout matches the
    /// original document even though the glyph shapes are sans-serif
    /// substitutes for whichever face the producer requested.
    ///
    /// When a CID has no Unicode mapping under the resolved collection (rare
    /// — both real-world fixtures probe every CID in the Adobe-Japan1 table
    /// without a miss) or when Droid Sans Fallback has no glyph for the
    /// resolved Unicode (sparse for archaic CJK ideographs at the edges of
    /// the Adobe collections), the paint is skipped but the advance is
    /// preserved so subsequent glyphs land at the correct text-space
    /// position.
    ///
    /// Honours vertical writing mode (`gs.text_wmode == 1`): the text cursor
    /// advances along y, the glyph origin is offset by the PDF's `(v_x, v_y)`
    /// from `/W2` / `/DW2`, and the glyph itself is painted with the same
    /// shape Droid Sans Fallback supplies (vertical-form variant glyphs are
    /// not provided — sans-serif glyph integrity is preferable to a blank
    /// column).
    #[cfg(feature = "cjk-render-fallback")]
    fn render_substituted_cjk(
        &self,
        target: &mut GlyphTarget<'_>,
        bytes: &[u8],
        font_info: &crate::fonts::FontInfo,
        collection: crate::fonts::predefined_cidfont::CharacterCollection,
        base_transform: Transform,
        gs: &GraphicsState,
    ) -> Result<f32> {
        let face = match render_cjk_fallback_face() {
            Some(f) => f,
            None => {
                Self::warn_cjk_fallback_unavailable(&font_info.base_font);
                return self.measure_only_advance(bytes, font_info, gs);
            }
        };
        let ttf_face = face.outline_face();
        let font_size = gs.font_size;
        let h_scale = gs.horizontal_scaling / 100.0;
        let units_per_em = face.units_per_em;
        let scale = font_size / units_per_em;

        let text_transform = Transform::from_row(
            gs.text_matrix.a,
            gs.text_matrix.b,
            gs.text_matrix.c,
            gs.text_matrix.d,
            gs.text_matrix.e,
            gs.text_matrix.f,
        );
        let combined_base = base_transform.pre_concat(text_transform);

        let mut x_cursor: f32 = 0.0;
        let mut y_cursor: f32 = 0.0;
        let wmode = gs.text_wmode;

        let mut glyphs_painted: usize = 0;
        let mut glyphs_missing: usize = 0;

        for (char_code, bytes_consumed) in TextCharIter::new(bytes, Some(font_info)) {
            // code == CID holds by construction: the load-time gate in
            // `FontInfo::from_dict` only sets `cjk_substitution` when the
            // /Encoding resolved to `Encoding::Identity` (Identity-H/V or an
            // Adobe-collection identity CMap stream). Non-Identity predefined
            // CMaps (90ms-RKSJ-H, GBK-EUC-H, …) carry raw legacy multi-byte
            // codes and are never routed here. ~keep
            let cid = u16::try_from(char_code).unwrap_or(0);

            // PDF advance metrics (font's own /W array) — paint position is
            // independent of the substituted glyph's native advance. ~keep
            let pdf_width = font_info.get_glyph_width(cid);
            let x_advance = pdf_width * font_size / 1000.0;
            let (y_step, paint_origin_dx, paint_origin_dy) = if wmode == 1 {
                let m = font_info.get_vertical_metrics(cid);
                (
                    m.w1y * font_size / 1000.0,
                    -m.v_x * font_size / 1000.0,
                    -m.v_y * font_size / 1000.0,
                )
            } else {
                (0.0, 0.0, 0.0)
            };

            // CID → Unicode → glyph_id. The PDF's CID is resolved to a
            // Unicode code point, then the bundled font's `cmap` maps that
            // point to a glyph_id. Source of the CID → Unicode mapping,
            // in priority order:
            //   1. the font's /ToUnicode CMap — authoritative for this
            //      font's CIDs (§9.10.2), and the only correct mapping for
            //      an Identity-encoded subset whose CIDs are not the Adobe
            //      collection's CIDs;
            //   2. the Adobe character collection table (e.g. UniJIS-UCS2-H
            //      for Adobe-Japan1) — the common case for the real
            //      predefined CIDFonts (Ryumin-Light, …) this substitution
            //      targets, which usually ship no /ToUnicode.
            // Either step can miss for CIDs outside both sources or Unicode
            // points outside Droid Sans Fallback's coverage — then we paint
            // nothing but still advance the cursor so the rest lands right. ~keep
            let mut gid: u16 = 0;
            let mut ch: char = '\0';
            let unicode = font_info
                .to_unicode
                .as_ref()
                .and_then(|lazy| lazy.get())
                .and_then(|cmap| cmap.first_char(&(cid as u32)))
                .filter(|c| !matches!(*c, '\u{FFFD}' | '\u{FFFE}' | '\u{FFFF}'))
                .or_else(|| collection.cid_to_unicode(cid).and_then(char::from_u32));
            if let Some(c) = unicode {
                ch = c;
                if let Some(g) = ttf_face.glyph_index(c) {
                    gid = g.to_u32() as u16;
                }
            }

            // Treat ASCII whitespace as advance-only: the glyph shape is a
            // blank box in DroidSans and would paint nothing anyway, but
            // routing through `outline_glyph` for every space costs a
            // path-build allocation we can skip. ~keep
            let is_whitespace = ch.is_whitespace();
            if gid != 0 && !is_whitespace {
                let mut pb = PathBuilder::new();
                let mut builder = SkiaOutlineBuilder(&mut pb);
                if ttf_face.outline_glyph(GlyphId::from(gid), &mut builder).is_some() {
                    if let Some(path) = pb.finish() {
                        let (rise_x, rise_y) = if wmode == 0 {
                            (0.0, gs.text_rise)
                        } else {
                            (gs.text_rise, 0.0)
                        };
                        let px = (x_cursor + paint_origin_dx) * h_scale + rise_x;
                        let py = y_cursor + paint_origin_dy + rise_y;
                        let glyph_transform = combined_base.pre_translate(px, py).pre_scale(scale * h_scale, scale);
                        self.place_glyph(target, &path, glyph_transform, base_transform);
                        glyphs_painted += 1;
                    }
                }
            } else if !is_whitespace {
                glyphs_missing += 1;
            }

            // Per ISO 32000-1:2008 §9.3.3, Tw applies only to the
            // single-byte character code 32. This substitution path is
            // only reached for Identity-encoded CIDFonts (see the
            // `code == CID` comment above), which are always 2-byte, so
            // `bytes_consumed == 1` never holds today — kept explicit
            // (rather than dropping Tw unconditionally) so this stays
            // correct if this path is ever reached for a 1-byte codespace. ~keep
            let word_space_eligible = bytes_consumed == 1 && ch == ' ';
            if wmode == 0 {
                x_cursor += x_advance + gs.char_space;
                if word_space_eligible {
                    x_cursor += gs.word_space;
                }
            } else {
                y_cursor += y_step + gs.char_space;
                if word_space_eligible {
                    y_cursor += gs.word_space;
                }
            }
        }

        if glyphs_missing > 0 {
            tracing::trace!(
                "CJK substitution painted {} glyphs, skipped {} \
                 (no Unicode mapping or no glyph in Droid Sans Fallback)",
                glyphs_painted,
                glyphs_missing
            );
        }
        // §9.4.4: tx = ((w0·Tfs)+Tc+Tw)·Th, ty has no Th factor. The paint
        // loop above defers Th to the per-glyph `px` computation, so the
        // returned text-space advance applies it here — matching
        // `measure_text_bytes`, which this function falls back to when the
        // bundled face is unavailable. ~keep
        Ok(if wmode == 0 { x_cursor * h_scale } else { y_cursor })
    }

    /// Advance-only fallback used when CJK substitution is requested but the
    /// bundled face is unavailable (feature off at the include site, or the
    /// loader failed). Returns the cumulative advance along the active writing
    /// axis so downstream text continues at the correct position even though
    /// no glyph was painted.
    #[cfg(feature = "cjk-render-fallback")]
    fn measure_only_advance(
        &self,
        bytes: &[u8],
        font_info: &crate::fonts::FontInfo,
        gs: &GraphicsState,
    ) -> Result<f32> {
        Ok(measure_text_bytes(bytes, gs, Some(font_info)))
    }

    /// Fallback simple rendering if no font found.
    /// Returns the total horizontal advance in PDF points.
    fn render_text_fallback(
        &self,
        target: &mut GlyphTarget<'_>,
        text: &str,
        base_transform: Transform,
        gs: &GraphicsState,
    ) -> Result<f32> {
        let font_size = gs.font_size;
        let char_width = font_size * 0.6;
        let mut x_cursor: f32 = 0.0;
        let h_scale = gs.horizontal_scaling / 100.0;

        let text_transform = Transform::from_row(
            gs.text_matrix.a,
            gs.text_matrix.b,
            gs.text_matrix.c,
            gs.text_matrix.d,
            gs.text_matrix.e,
            gs.text_matrix.f,
        );
        // Th stretches the box along with the pitch; a negative Th mirrors it. ~keep
        let transform = base_transform.pre_concat(text_transform).pre_scale(h_scale, 1.0);

        for c in text.chars() {
            if !c.is_whitespace() {
                let mut pb = PathBuilder::new();
                if let Some(rect) = tiny_skia::Rect::from_xywh(x_cursor, 0.0, char_width * 0.8, font_size * 0.8) {
                    pb.push_rect(rect);
                    if let Some(path) = pb.finish() {
                        self.place_glyph(target, &path, transform, base_transform);
                    }
                }
            }

            x_cursor += char_width + gs.char_space;
            if c == ' ' {
                x_cursor += gs.word_space;
            }
        }

        Ok(x_cursor * h_scale)
    }
}

impl Default for TextRasterizer {
    fn default() -> Self {
        Self::new()
    }
}

/// Text-space shift of a `TJ` number: `-offset/1000 * Tfs`, scaled by `Th` in
/// horizontal mode (ISO 32000-1 §9.4.4).
pub(crate) fn tj_offset_shift(offset: f32, gs: &GraphicsState) -> f32 {
    let shift = (-offset / 1000.0) * gs.font_size;
    if gs.text_wmode == 0 {
        shift * gs.horizontal_scaling / 100.0
    } else {
        shift
    }
}

/// Compute the PDF-spec text advance for `bytes` without painting,
/// returning the scalar magnitude along the active writing axis.
///
/// Mirrors the advance math in [`TextRasterizer::render_unicode_text`] but
/// without any glyph outline work. Per ISO 32000-1 §9.4.4:
///
/// - Horizontal mode (`gs.text_wmode == 0`):
///   `tx = ((w0 * Tfs) + Tc + Tw) * Th`
/// - Vertical mode (`gs.text_wmode == 1`):
///   `ty = (w1y * Tfs) + Tc + Tw`
///
/// `w0` / `w1y` are in 1000ths of an em, `Tfs` is the font size, `Tc` is
/// `char_space`, `Tw` is `word_space` (applied at the space CID 0x20), and
/// `Th` is `horizontal_scaling / 100` (used in horizontal mode only — per
/// §9.3.4 horizontal scaling is along the writing direction).
///
/// When no font metrics are available we fall back to a 0.6 em estimate per
/// character — same constant `render_text_fallback` uses for the visible path,
/// so the suppressed branch stays consistent with the painted branch.
pub(crate) fn measure_text_bytes(bytes: &[u8], gs: &GraphicsState, font_info: Option<&crate::fonts::FontInfo>) -> f32 {
    let font_size = gs.font_size;
    let h_scale = gs.horizontal_scaling / 100.0;
    let wmode = gs.text_wmode;
    let mut advance: f32 = 0.0;

    if let Some(font) = font_info {
        // `char_codes_with_len` keeps the segmentation identical to the
        // painted path's width lookups (UTF-8 CMaps are variable-width), so
        // the measured advance matches what rendering would have produced.
        // It also reports each code's byte count, which the word-spacing
        // rule below needs. ~keep
        for (code, nbytes) in char_codes_with_len(bytes, font) {
            // GH #1631: for a Type0 font `code` is a content-stream
            // character code, not a CID — it must go through `code_to_cid`
            // before it keys /W, /DW, or /W2, or a non-Identity
            // predefined/embedded CMap gets the wrong metrics (this is the
            // invisible/skipped-text twin of the same bug fixed in
            // `render_unicode_text`'s `cids` array above). Simple (non-
            // Type0) fonts have no CID step at all — the raw code IS the
            // width-table key. ~keep
            let char_code = if font.subtype == "Type0" {
                font.code_to_cid(code)
            } else {
                u16::try_from(code).unwrap_or(0)
            };
            // Per ISO 32000-1 §9.4.4 the advance formula differs by writing
            // mode:
            //   horizontal: tx = ((w0 * Tfs) + Tc + Tw) * Th
            //   vertical:   ty = (w1y * Tfs) + Tc + Tw       (NO Th)
            // Tz is defined as glyph stretching along the *horizontal*
            // direction only (§9.3.4); it does not scale vertical w1y or
            // vertical Tc / Tw.
            // Per §9.3.3, Tw applies only to the single-byte code 32 — a
            // 2-byte CID 0x0020 under Identity-H/V or another multi-byte
            // CMap must not take Tw. ~keep
            let word_space_eligible = nbytes == 1 && code == 0x20;
            if wmode == 0 {
                // font_matrix_a converts /Widths glyph-space values to
                // text-space units; standard fonts default to 0.001
                // (equivalent to the old hardcoded /1000.0), but a Type 3
                // font's own /FontMatrix[0] can differ (GH#1780). ~keep
                let glyph_adv = font.get_glyph_width(char_code) * font_size * font.font_matrix_a;
                advance += (glyph_adv + gs.char_space) * h_scale;
                if word_space_eligible {
                    advance += gs.word_space * h_scale;
                }
            } else {
                let w1y = font.get_vertical_metrics(char_code).w1y;
                let glyph_adv = w1y * font_size / 1000.0;
                advance += glyph_adv + gs.char_space;
                if word_space_eligible {
                    advance += gs.word_space;
                }
            }
        }
    } else {
        // No font info — 0.6 em estimate per byte. Match the wmode-aware
        // arm above by omitting h_scale in vertical mode. ~keep
        let char_width = font_size * 0.6;
        for &b in bytes {
            if wmode == 0 {
                advance += (char_width + gs.char_space) * h_scale;
                if b == 0x20 {
                    advance += gs.word_space * h_scale;
                }
            } else {
                advance += char_width + gs.char_space;
                if b == 0x20 {
                    advance += gs.word_space;
                }
            }
        }
    }
    advance
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::graphics_state::GraphicsState;
    use crate::fonts::{Encoding, FontInfo, VerticalMetrics};
    use std::collections::{BTreeMap, HashMap};
    use std::sync::{Arc, Mutex};
    use tracing::Level;
    use tracing_subscriber::Layer;
    use tracing_subscriber::layer::SubscriberExt as _;

    #[derive(Clone, Debug)]
    struct CapturedEvent {
        level: Level,
        fields: BTreeMap<String, String>,
    }

    #[derive(Clone, Default)]
    struct EventCapture(Arc<Mutex<Vec<CapturedEvent>>>);

    impl<S> Layer<S> for EventCapture
    where
        S: tracing::Subscriber,
    {
        fn on_event(&self, event: &tracing::Event<'_>, _context: tracing_subscriber::layer::Context<'_, S>) {
            let mut visitor = FieldCapture::default();
            event.record(&mut visitor);
            self.0.lock().unwrap().push(CapturedEvent {
                level: *event.metadata().level(),
                fields: visitor.0,
            });
        }
    }

    #[derive(Default)]
    struct FieldCapture(BTreeMap<String, String>);

    impl tracing::field::Visit for FieldCapture {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0.insert(field.name().to_string(), format!("{value:?}"));
        }

        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.0.insert(field.name().to_string(), value.to_string());
        }
    }

    fn capture_events(operation: impl FnOnce()) -> Vec<CapturedEvent> {
        let capture = EventCapture::default();
        let subscriber = tracing_subscriber::registry().with(capture.clone());
        tracing::subscriber::with_default(subscriber, operation);
        capture.0.lock().unwrap().clone()
    }

    fn font_with_wide_substitution() -> Vec<u8> {
        // GSUB3 maps A (36) to 65573; narrowing aliases B (37). ~keep
        const GSUB: &[u8] = &[
            0, 1, 0, 0, 0, 10, 0, 30, 0, 44, 0, 1, 68, 70, 76, 84, 0, 8, 0, 4, 0, 0, 0, 0, 255, 255, 0, 1, 0, 0, 0, 1,
            108, 105, 103, 97, 0, 8, 0, 0, 0, 1, 0, 0, 0, 1, 0, 4, 0, 1, 0, 0, 0, 1, 0, 8, 0, 3, 0, 0, 0, 9, 1, 0, 1,
            0, 1, 0, 1, 0, 36,
        ];
        const HEADER_LEN: usize = 12;
        const RECORD_LEN: usize = 16;
        let mut font = crate::fonts::bundled::DEJAVU_SANS.to_vec();
        let count = usize::from(u16::from_be_bytes(font[4..6].try_into().unwrap()));
        let record = font[HEADER_LEN..HEADER_LEN + count * RECORD_LEN]
            .as_chunks::<RECORD_LEN>()
            .0
            .iter()
            .position(|record| &record[..4] == b"GSUB")
            .expect("bundled font has GSUB");
        let record = HEADER_LEN + record * RECORD_LEN;
        let offset = u32::try_from(font.len()).unwrap();
        let mut padded = GSUB.to_vec();
        padded.resize(padded.len().next_multiple_of(4), 0);
        let checksum = padded
            .as_chunks::<4>()
            .0
            .iter()
            .fold(0_u32, |sum, bytes| sum.wrapping_add(u32::from_be_bytes(*bytes)));
        font[record + 4..record + 8].copy_from_slice(&checksum.to_be_bytes());
        font[record + 8..record + 12].copy_from_slice(&offset.to_be_bytes());
        font[record + 12..record + RECORD_LEN].copy_from_slice(&u32::try_from(GSUB.len()).unwrap().to_be_bytes());
        font.extend_from_slice(&padded);
        font
    }

    fn render_shaping_probe(font: Vec<u8>, text: &str) -> (Pixmap, Vec<CapturedEvent>) {
        let rasterizer = TextRasterizer::with_fontdb(Arc::new(fontdb::Database::new()));
        let mut pixmap = Pixmap::new(96, 96).unwrap();
        let gs = GraphicsState {
            font_size: 24.0,
            ..Default::default()
        };
        let events = capture_events(|| {
            let mut target = GlyphTarget::Paint {
                pixmap: &mut pixmap,
                paint: &GlyphPaint::new(&gs, None),
                clip: None,
            };
            rasterizer
                .render_unicode_text(
                    &mut target,
                    UnicodeGlyphRun {
                        text,
                        bytes: text.as_bytes(),
                        font_info: None,
                        pdf_font_name: "synthetic",
                        allow_fallback: false,
                        paint_missing_glyphs: false,
                    },
                    None,
                    Arc::new(font),
                    0,
                    GlyphPlacement {
                        base_transform: Transform::from_scale(1.0, -1.0).post_translate(8.0, 64.0),
                        gs: &gs,
                    },
                )
                .unwrap();
        });
        (pixmap, events)
    }

    #[test]
    fn should_preserve_wide_shaped_glyph_ids_without_aliasing() {
        let bytes = font_with_wide_substitution();
        let font = build_shaping_font(&Arc::new(bytes.clone()), 0).unwrap();
        let mut buffer = harfrust::Buffer::new();
        buffer.push_str("A");
        buffer.guess_segment_properties();
        harfrust::shape(
            &harfrust::ShaperFont::new(&font),
            &mut buffer,
            harfrust::ShapeOptions::new(),
        )
        .unwrap();
        assert_eq!(buffer.glyph_infos()[0].glyph_id, 65573);
        let (control, _) = render_shaping_probe(bytes.clone(), "B");
        assert!(
            control.data().as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0),
            "control B must paint"
        );
        let (actual, events) = render_shaping_probe(bytes, "A");
        assert!(
            actual.data().as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0),
            "missing wide outline must not paint B"
        );
        let warnings: Vec<_> = events
            .iter()
            .filter(|event| {
                event
                    .fields
                    .get("error_code")
                    .is_some_and(|code| code == "glyph_dropped")
            })
            .collect();
        assert_eq!(warnings.len(), 1);
        let message = warnings[0].fields.get("message").unwrap();
        assert!(message.contains("(glyph 65573)"), "{message}");
        assert!(!message.contains("(glyph 37)"), "{message}");
    }

    /// A run with no drops must produce no warning.
    #[test]
    fn empty_glyph_drop_tally_produces_no_warning() {
        assert!(GlyphDropTally::default().warning("AnyFont").is_none());
    }

    /// The warning describes the first dropped glyph and count without
    /// exposing the PDF-provided font name.
    #[test]
    fn glyph_drop_warning_hides_font_and_preserves_details() {
        const SECRET_FONT: &str = "CONFIDENTIAL_FONT_27f4";
        const EXPECTED_MESSAGE: &str = "font 'redacted' painted nothing for 3 glyph(s) while advancing the cursor; \
            first was code 0x41 (glyph 7): no outline. The page renders with a gap that reads as whitespace \
            downstream. Reported once per font per page.";
        let mut tally = GlyphDropTally::default();
        tally.record("no outline", 0x41, 7);
        tally.record("no glyph id", 0x42, 0);
        tally.record("no outline", 0x43, 9);
        let rasterizer = TextRasterizer::with_fontdb(Arc::new(fontdb::Database::new()));

        let sink = crate::extractors::warnings::WarningSink::new();
        let _scope = sink.enter();
        let events = capture_events(|| {
            for font_name in [SECRET_FONT, "3", "no outline", "font"] {
                rasterizer.report_drops(&tally, font_name);
            }
        });
        let mine = sink
            .snapshot()
            .into_iter()
            .filter(|warning| {
                warning.category == crate::extractors::warnings::WarningCategory::GlyphDropped
                    && warning.message == EXPECTED_MESSAGE
            })
            .count();
        assert_eq!(
            mine, 1,
            "report_drops pushes the redacted message; the sink collapses the identical repeats of it that other font names produce"
        );
        let rendered = format!("{events:?}");
        assert!(!rendered.contains(SECRET_FONT));
        assert_eq!(
            events
                .iter()
                .filter(|event| {
                    event.level == Level::WARN
                        && event.fields.get("operation").map(String::as_str) == Some("render_glyph")
                        && event.fields.get("error_code").map(String::as_str) == Some("glyph_dropped")
                })
                .count(),
            4
        );
    }

    #[test]
    fn tracing_macros_do_not_reference_sensitive_pdf_payloads() {
        let source = include_str!("text_rasterizer.rs");
        let mut invocation = String::new();
        let mut collecting = false;

        for line in source.lines() {
            if line.contains("tracing::") || line.contains("diagnostics::diag_") {
                invocation.clear();
                collecting = true;
            }
            if collecting {
                invocation.push_str(line);
                invocation.push('\n');
                if line.contains(");") {
                    for forbidden in ["base_font", "pdf_font_name", "unicode_text"] {
                        assert!(
                            !invocation
                                .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
                                .any(|identifier| identifier == forbidden),
                            "tracing macro exposes {forbidden}: {invocation}"
                        );
                    }
                    assert!(
                        !invocation.contains("gs.font_name"),
                        "tracing macro exposes gs.font_name: {invocation}"
                    );
                    collecting = false;
                }
            }
        }
        assert!(!collecting, "unterminated tracing macro in source audit");
    }

    #[test]
    fn font_recovery_warnings_hide_pdf_font_names() {
        const SECRET_FONT: &str = "CONFIDENTIAL_FONT_8c15";
        let events = capture_events(|| {
            TextRasterizer::warn_font_not_found(SECRET_FONT);
            TextRasterizer::warn_invalid_embedded_font(SECRET_FONT);
            TextRasterizer::warn_cjk_fallback_unavailable(SECRET_FONT);
        });

        let rendered = format!("{events:?}");
        assert!(!rendered.contains(SECRET_FONT));
        for (operation, error_code) in [
            ("resolve_font", "font_not_found"),
            ("parse_embedded_font", "invalid_font_data"),
            ("load_cjk_fallback", "font_unavailable"),
        ] {
            assert_eq!(
                events
                    .iter()
                    .filter(|event| {
                        event.level == Level::WARN
                            && event.fields.get("operation").map(String::as_str) == Some(operation)
                            && event.fields.get("error_code").map(String::as_str) == Some(error_code)
                    })
                    .count(),
                1,
                "missing exact {operation}/{error_code} warning: {events:#?}"
            );
        }
    }

    /// A font is named once per page, not once per text run (#991) and not
    /// once per process: the latch clears with `reset_page_warnings`, so the
    /// next page names the same broken font again. A different failure
    /// reason on the same font still reports.
    #[test]
    fn glyph_drop_report_is_once_per_font_and_reason_per_page() {
        let rasterizer = TextRasterizer::with_fontdb(std::sync::Arc::new(fontdb::Database::new()));
        assert!(rasterizer.first_report_for("OncePerPage+UniqueA", "no outline"));
        assert!(!rasterizer.first_report_for("OncePerPage+UniqueA", "no outline"));
        assert!(rasterizer.first_report_for("OncePerPage+UniqueA", "no glyph id"));
        assert!(rasterizer.first_report_for("OncePerPage+UniqueB", "no outline"));

        rasterizer.reset_page_warnings();
        assert!(rasterizer.first_report_for("OncePerPage+UniqueA", "no outline"));
    }

    static FONTDB_LOADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn counting_fontdb_loader() -> Arc<fontdb::Database> {
        FONTDB_LOADS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Arc::new(fontdb::Database::new())
    }

    fn one_page_doc() -> PdfDocument {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>",
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (number, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend(format!("{} 0 obj\n{object}\nendobj\n", number + 1).as_bytes());
        }
        let xref = pdf.len();
        let size = objects.len() + 1;
        pdf.extend(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
        for offset in offsets {
            pdf.extend(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
        PdfDocument::from_bytes(pdf).expect("open one-page PDF")
    }

    /// The system font database is built on the first lookup of a font the
    /// document does not embed, once per rasterizer, and never for text an
    /// embedded font paints.
    #[test]
    fn system_fontdb_is_built_on_first_non_embedded_font_lookup() {
        use std::sync::atomic::Ordering::SeqCst;

        let rasterizer = TextRasterizer::with_fontdb_loader(counting_fontdb_loader);
        assert_eq!(FONTDB_LOADS.load(SeqCst), 0, "construction must not build the database");

        let mut font = make_vertical_test_font();
        font.base_font = "DejaVuSans".to_string();
        font.subtype = "TrueType".to_string();
        font.encoding = Encoding::Standard("WinAnsiEncoding".to_string());
        font.embedded_font_data = Some(Arc::new(crate::fonts::bundled::DEJAVU_SANS.to_vec()));
        font.is_truetype_font = true;
        font.cid_to_gid_map = None;
        font.cid_font_type = None;
        font.wmode = 0;
        let fonts = HashMap::from([("F0".to_string(), Arc::new(font))]);
        let mut gs = GraphicsState::new();
        gs.font_size = 12.0;
        gs.font_name = Some("F0".to_string());
        let mut glyphs = 0;
        rasterizer
            .visit_text_glyphs(
                TextRun::String(b"Ok"),
                Transform::identity(),
                &gs,
                &one_page_doc(),
                &fonts,
                &mut |_, _, _| glyphs += 1,
            )
            .expect("embedded text lays out");
        assert_eq!(glyphs, 2, "the embedded face paints both glyphs");
        assert_eq!(
            FONTDB_LOADS.load(SeqCst),
            0,
            "embedded text must not build the database"
        );

        assert!(
            rasterizer.load_font_data("Helvetica").is_none(),
            "the loaded database is empty"
        );
        assert_eq!(FONTDB_LOADS.load(SeqCst), 1, "a non-embedded font builds the database");
        assert!(rasterizer.load_font_data("Times-Roman").is_none());
        assert_eq!(
            FONTDB_LOADS.load(SeqCst),
            1,
            "the database is built once per rasterizer"
        );
    }

    /// Query helper: the family name the CJK fallback resolver looks up.
    #[cfg(feature = "cjk-render-fallback")]
    fn query_droid_fallback(db: &fontdb::Database) -> Option<fontdb::ID> {
        db.query(&fontdb::Query {
            families: &[fontdb::Family::Name("Droid Sans Fallback")],
            weight: fontdb::Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            style: fontdb::Style::Normal,
        })
    }

    /// The bundled CJK fallback (feature `cjk-render-fallback`) must provide
    /// real glyph coverage for the Adobe predefined character collections even
    /// on a host with NO fonts installed. Build a database holding only the
    /// bundled face — deliberately skipping `load_system_fonts` — and confirm
    /// it is both discoverable under the family name the resolver queries and
    /// able to outline representative CJK glyphs. Host-independent: it never
    /// consults system fonts.
    #[cfg(feature = "cjk-render-fallback")]
    #[test]
    fn bundled_cjk_fallback_covers_cjk_without_system_fonts() {
        let mut db = fontdb::Database::new();
        db.load_font_data(crate::fonts::form_fallback::font_bytes(crate::fonts::form_fallback::Fallback::Cjk).to_vec());
        let id = query_droid_fallback(&db).expect("bundled Droid Sans Fallback must be queryable by family name");

        // Representative Japanese kanji / Chinese hanzi / Korean hangul from
        // the Adobe-Japan1 / Adobe-GB1 / Adobe-Korea1 collections. ~keep
        let covered = db
            .with_face_data(id, |data, index| {
                let face = OutlineFace::new(data, index).expect("parse bundled face");
                ['東', '中', '가'].iter().all(|&c| face.glyph_index(c).is_some())
            })
            .expect("bundled face data must be present");
        assert!(covered, "bundled CJK fallback must cover representative CJK glyphs");
    }

    fn face_ids(db: &fontdb::Database) -> Vec<fontdb::ID> {
        db.faces().map(|face| face.id).collect()
    }

    /// Faces resolved from one font file (every face of a `.ttc`) must share a
    /// single in-memory copy of the file, not one copy per face.
    #[test]
    fn faces_of_one_font_file_share_one_byte_buffer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("shared.ttf");
        std::fs::write(&path, crate::fonts::bundled::DEJAVU_SANS).expect("write font");
        let mut db = fontdb::Database::new();
        db.load_font_file(&path).expect("load font file");
        db.load_font_file(&path).expect("load font file");
        let ids = face_ids(&db);
        assert_eq!(ids.len(), 2);
        let (first, _) = cached_font_bytes(ids[0], &db).expect("first face bytes");
        let (second, _) = cached_font_bytes(ids[1], &db).expect("second face bytes");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.as_slice(), crate::fonts::bundled::DEJAVU_SANS);
    }

    /// A font file evicted past the byte budget is re-read on demand and its
    /// parsed faces are dropped with it.
    #[test]
    fn font_file_cache_evicts_least_recently_used_past_budget() {
        let font = crate::fonts::bundled::DEJAVU_SANS;
        let mut cache = FontFileCache::new();
        cache.budget_bytes = font.len() * 2;
        let a = std::path::Path::new("a.ttf");
        let b = std::path::Path::new("b.ttf");
        let c = std::path::Path::new("c.ttf");
        cache.insert(a, Arc::new(font.to_vec()));
        cache.insert(b, Arc::new(font.to_vec()));
        assert!(cache.get(a).is_some(), "touch a so b is least recently used");
        let (_, evicted) = cache.insert(c, Arc::new(font.to_vec()));
        assert_eq!(evicted.len(), 1);
        assert!(cache.get(b).is_none(), "b was least recently used");
        assert!(cache.get(a).is_some() && cache.get(c).is_some());
        assert_eq!(cache.total_bytes, font.len() * 2);
    }

    /// A single font larger than the budget is still served.
    #[test]
    fn font_file_cache_keeps_oversized_entry() {
        let mut cache = FontFileCache::new();
        cache.budget_bytes = 1;
        let (data, evicted) = cache.insert(std::path::Path::new("big.ttf"), Arc::new(vec![0u8; 16]));
        assert!(evicted.is_empty());
        assert_eq!(data.len(), 16);
        assert!(cache.get(std::path::Path::new("big.ttf")).is_some());
    }

    /// Evicting a font file drops the parsed faces built over it and leaves
    /// faces over other files alone. Uses a private path and buffers so the
    /// process-wide cache is not cleared under concurrent tests.
    #[test]
    fn evicting_a_font_file_drops_only_its_parsed_faces() {
        let evicted_data = Arc::new(crate::fonts::bundled::DEJAVU_SANS.to_vec());
        let kept_data = Arc::new(crate::fonts::bundled::DEJAVU_SANS.to_vec());
        let mut db = fontdb::Database::new();
        db.load_font_data(evicted_data.to_vec());
        db.load_font_data(kept_data.to_vec());
        let (evicted_id, kept_id) = (face_ids(&db)[0], face_ids(&db)[1]);
        cached_face((false, evicted_id, 0), Arc::clone(&evicted_data)).expect("face");
        cached_face((false, kept_id, 0), Arc::clone(&kept_data)).expect("face");
        drop_faces_over(&[Arc::clone(&evicted_data)]);
        let guard = FACE_CACHE.get().expect("face cache").lock().unwrap();
        assert!(guard.values().all(|face| !Arc::ptr_eq(&face.data, &evicted_data)));
        assert!(guard.values().any(|face| Arc::ptr_eq(&face.data, &kept_data)));
        drop(guard);
        let mut cache = FontFileCache::new();
        cache.insert(std::path::Path::new("x.ttf"), Arc::clone(&kept_data));
        assert_eq!(cache.clear().len(), 1);
        assert_eq!(cache.total_bytes, 0);
    }

    /// The system database holds the bundled CJK face in memory, so a lookup
    /// hands back that allocation instead of copying it.
    #[cfg(feature = "cjk-render-fallback")]
    #[test]
    fn bundled_cjk_face_bytes_are_shared_not_copied() {
        let mut db = fontdb::Database::new();
        db.load_font_source(fontdb::Source::Binary(bundled_cjk_bytes()));
        let (got, _) = cached_font_bytes(face_ids(&db)[0], &db).expect("face bytes");
        assert!(Arc::ptr_eq(&bundled_cjk_bytes(), &got));
    }

    /// The process-wide system font database must always expose a CJK-capable
    /// "Droid Sans Fallback" face when the feature is on — the guaranteed
    /// last-resort lookup key `get_cjk_fallback_cached` and `load_font_data`
    /// rely on. Without the feature this would be absent on a CJK-fontless host
    /// and composite fonts with no embedded outlines would render blank.
    #[cfg(feature = "cjk-render-fallback")]
    #[test]
    fn system_fontdb_registers_cjk_fallback() {
        assert!(
            query_droid_fallback(&system_fontdb()).is_some(),
            "system_fontdb must expose Droid Sans Fallback under cjk-render-fallback"
        );
    }

    /// Build a minimal Type0 FontInfo for advance-measurement tests.
    /// All horizontal widths are 1000 (one full em) and vertical metrics
    /// default to [`VerticalMetrics::SPEC_DEFAULT`] (`w1y = -1000`,
    /// `v_x = 500`, `v_y = 880`). Identity-V signals vertical writing.
    pub(super) fn make_vertical_test_font() -> FontInfo {
        FontInfo {
            base_font: "TestVertical".to_string(),
            subtype: "Type0".to_string(),
            encoding: Encoding::Identity,
            to_unicode: None,
            font_weight: None,
            flags: None,
            stem_v: None,
            ascent: 0.95,
            descent: -0.35,
            embedded_font_data: None,
            truetype_cmap: std::sync::OnceLock::new(),
            embedded_glyph_names: std::sync::OnceLock::new(),
            is_truetype_font: false,
            widths: None,
            first_char: None,
            last_char: None,
            font_matrix_a: 0.001,
            default_width: 1000.0,
            cid_to_gid_map: Some(crate::fonts::CIDToGIDMap::Identity),
            cid_system_info: None,
            cid_font_type: Some("CIDFontType2".to_string()),
            cid_widths: None,
            cid_default_width: 1000.0,
            has_explicit_dw: true,
            cff_gid_map: None,
            cff_cid_to_gid: None,
            multi_char_map: HashMap::new(),
            byte_to_char_table: std::sync::OnceLock::new(),
            type0_unicode_memo: std::sync::Arc::new(std::sync::RwLock::new(HashMap::new())),
            byte_to_width_table: std::sync::OnceLock::new(),
            weight_memo: std::sync::OnceLock::new(),
            italic_memo: std::sync::OnceLock::new(),
            std14_memo: std::sync::OnceLock::new(),
            diff_glyph_names: HashMap::new(),
            wmode: 1,
            cid_vertical_metrics: None,
            cid_default_vertical_metrics: VerticalMetrics::SPEC_DEFAULT,
            cjk_substitution: None,
            has_explicit_base_encoding: false,
            embedded_cid_map: None,
        }
    }

    /// Build a Type0/CIDFontType0 FontInfo reproducing the font dict of GH
    /// #1631's reported document verbatim: `/BaseFont /MSungStd-Light-Acro`,
    /// `/Encoding /UniCNS-UCS2-H`, `/CIDSystemInfo <</Registry (Adobe)
    /// /Ordering (CNS1) /Supplement 3>>`, `/DW 1000`, and the exact `/W`
    /// array from object 18 of that PDF (`sha256
    /// ceb46d5e88e6...bfd12bfb5d0`, opaque id `e4ae9f871f`, corpus path
    /// `test_documents/pdf/pdfa_045.pdf`). Not a synthetic approximation —
    /// every width below was read out of the real PDF bytes. ~keep
    fn make_uni_cns_ucs2_test_font() -> FontInfo {
        let mut font = make_vertical_test_font();
        font.base_font = "MSungStd-Light-Acro".to_string();
        font.encoding = Encoding::Standard("UniCNS-UCS2-H".to_string());
        font.wmode = 0;
        font.cid_font_type = Some("CIDFontType0".to_string());
        font.cid_to_gid_map = None;
        font.cid_system_info = Some(crate::fonts::CIDSystemInfo {
            registry: "Adobe".to_string(),
            ordering: "CNS1".to_string(),
            supplement: 3,
        });
        font.cid_default_width = 1000.0;
        font.has_explicit_dw = true;
        font.cid_widths = Some(HashMap::from([
            (1, 250.0),
            (2, 250.0),
            (3, 408.0),
            (4, 668.0),
            (5, 490.0),
            (6, 875.0),
            (7, 698.0),
            (8, 250.0),
            (9, 240.0),
            (10, 240.0),
            (11, 417.0),
            (12, 667.0),
            (13, 250.0),
            (14, 313.0),
            (15, 250.0),
            (16, 520.0),
            (17, 500.0),
            (18, 500.0),
            (19, 500.0),
            (20, 500.0),
            (21, 500.0),
            (22, 500.0),
            (23, 500.0),
            (24, 500.0),
            (25, 500.0),
            (26, 500.0),
            (27, 250.0),
            (28, 250.0),
            (29, 667.0),
            (30, 667.0),
            (31, 667.0),
            (32, 396.0),
            (33, 921.0),
            (34, 677.0),
            (35, 615.0),
            (36, 719.0),
            (37, 760.0),
            (38, 625.0),
            (39, 552.0),
            (40, 771.0),
            (41, 802.0),
            (42, 354.0),
            (43, 354.0),
            (44, 781.0),
            (45, 604.0),
            (46, 927.0),
            (47, 750.0),
            (48, 823.0),
            (49, 563.0),
            (50, 823.0),
            (51, 729.0),
            (52, 542.0),
            (53, 698.0),
            (54, 771.0),
            (55, 729.0),
            (56, 948.0),
            (57, 771.0),
            (58, 677.0),
            (59, 635.0),
            (60, 344.0),
            (61, 520.0),
            (62, 344.0),
            (63, 469.0),
            (64, 500.0),
            (65, 250.0),
            (66, 469.0),
            (67, 521.0),
            (68, 427.0),
            (69, 521.0),
            (70, 438.0),
            (71, 271.0),
            (72, 469.0),
            (73, 531.0),
            (74, 250.0),
            (75, 250.0),
            (76, 458.0),
            (77, 240.0),
            (78, 802.0),
            (79, 531.0),
            (80, 500.0),
            (81, 521.0),
            (82, 521.0),
            (83, 365.0),
            (84, 333.0),
            (85, 292.0),
            (86, 521.0),
            (87, 458.0),
            (88, 677.0),
            (89, 479.0),
            (90, 458.0),
            (91, 427.0),
            (92, 480.0),
            (93, 496.0),
            (94, 480.0),
            (95, 667.0),
        ]));
        font
    }

    /// Tw follows the source code, not the decoded space: a two-byte legacy code that maps to
    /// U+0020 takes none (ISO 32000-1 §9.3.3).
    #[test]
    fn shaped_text_applies_word_spacing_only_to_the_single_byte_code_32() {
        let mut font = make_vertical_test_font();
        font.encoding = Encoding::Standard("GBK-EUC-H".to_string());
        font.wmode = 0;
        let rasterizer = TextRasterizer::with_fontdb(Arc::new(fontdb::Database::new()));
        let gs = GraphicsState {
            font_size: 24.0,
            word_space: 10.0,
            ..Default::default()
        };
        for (bytes, expected) in [(&[0x20_u8][..], 34.0_f32), (&[0xA1, 0xA1][..], 24.0)] {
            let mut pixmap = Pixmap::new(96, 96).unwrap();
            let mut target = GlyphTarget::Paint {
                pixmap: &mut pixmap,
                paint: &GlyphPaint::new(&gs, None),
                clip: None,
            };
            let advance = rasterizer
                .render_unicode_text(
                    &mut target,
                    UnicodeGlyphRun {
                        text: " ",
                        bytes,
                        font_info: Some(&font),
                        pdf_font_name: "synthetic",
                        allow_fallback: false,
                        paint_missing_glyphs: false,
                    },
                    None,
                    Arc::new(crate::fonts::bundled::DEJAVU_SANS.to_vec()),
                    0,
                    GlyphPlacement {
                        base_transform: Transform::identity(),
                        gs: &gs,
                    },
                )
                .unwrap();
            assert!((advance - expected).abs() < 0.01, "{bytes:02X?}: {advance}");
        }
    }

    /// A ToUnicode mapping of one code to two chars must not shift the space behind it onto
    /// another source code.
    #[test]
    fn shaped_text_keeps_word_spacing_after_a_one_to_many_mapping() {
        let mut font = make_vertical_test_font();
        font.encoding = Encoding::Standard("90ms-RKSJ-H".to_string());
        font.wmode = 0;
        font.to_unicode = Some(crate::fonts::cmap::LazyCMap::new(
            b"1 begincodespacerange <00> <FF> endcodespacerange 2 beginbfchar <41> <00410042> <20> <0020> endbfchar"
                .to_vec(),
        ));
        let rasterizer = TextRasterizer::with_fontdb(Arc::new(fontdb::Database::new()));
        let gs = GraphicsState {
            font_size: 24.0,
            word_space: 10.0,
            ..Default::default()
        };
        let mut pixmap = Pixmap::new(96, 96).unwrap();
        let mut target = GlyphTarget::Paint {
            pixmap: &mut pixmap,
            paint: &GlyphPaint::new(&gs, None),
            clip: None,
        };
        let advance = rasterizer
            .render_unicode_text(
                &mut target,
                UnicodeGlyphRun {
                    text: "AB ",
                    bytes: &[0x41, 0x20],
                    font_info: Some(&font),
                    pdf_font_name: "synthetic",
                    allow_fallback: false,
                    paint_missing_glyphs: false,
                },
                None,
                Arc::new(crate::fonts::bundled::DEJAVU_SANS.to_vec()),
                0,
                GlyphPlacement {
                    base_transform: Transform::identity(),
                    gs: &gs,
                },
            )
            .unwrap();
        assert!((advance - 58.0).abs() < 0.01, "{advance}");
    }

    /// ISO 32000-1 9.3.3 applies Tw once per code 32, even when ToUnicode expands it to two spaces.
    #[test]
    fn shaped_text_applies_word_spacing_once_per_expanded_code_32() {
        let mut font = make_vertical_test_font();
        font.encoding = Encoding::Standard("90ms-RKSJ-H".to_string());
        font.wmode = 0;
        font.to_unicode = Some(crate::fonts::cmap::LazyCMap::new(
            b"1 begincodespacerange <00> <FF> endcodespacerange 2 beginbfchar <41> <0041> <20> <00200020> endbfchar"
                .to_vec(),
        ));
        let rasterizer = TextRasterizer::with_fontdb(Arc::new(fontdb::Database::new()));
        let gs = GraphicsState {
            font_size: 24.0,
            word_space: 10.0,
            ..Default::default()
        };
        let mut pixmap = Pixmap::new(96, 96).unwrap();
        let mut target = GlyphTarget::Paint {
            pixmap: &mut pixmap,
            paint: &GlyphPaint::new(&gs, None),
            clip: None,
        };
        let advance = rasterizer
            .render_unicode_text(
                &mut target,
                UnicodeGlyphRun {
                    text: "A  ",
                    bytes: &[0x41, 0x20],
                    font_info: Some(&font),
                    pdf_font_name: "synthetic",
                    allow_fallback: false,
                    paint_missing_glyphs: false,
                },
                None,
                Arc::new(crate::fonts::bundled::DEJAVU_SANS.to_vec()),
                0,
                GlyphPlacement {
                    base_transform: Transform::identity(),
                    gs: &gs,
                },
            )
            .unwrap();
        assert!((advance - 58.0).abs() < 0.01, "{advance}");
    }

    /// Tw follows the single-byte code 32 even when ToUnicode maps it to a non-space.
    #[test]
    fn shaped_text_applies_word_spacing_to_a_code_32_that_decodes_to_a_letter() {
        let mut font = make_vertical_test_font();
        font.encoding = Encoding::Standard("90ms-RKSJ-H".to_string());
        font.wmode = 0;
        font.to_unicode = Some(crate::fonts::cmap::LazyCMap::new(
            b"1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <20> <0041> endbfchar".to_vec(),
        ));
        let rasterizer = TextRasterizer::with_fontdb(Arc::new(fontdb::Database::new()));
        let gs = GraphicsState {
            font_size: 24.0,
            word_space: 10.0,
            ..Default::default()
        };
        let mut pixmap = Pixmap::new(96, 96).unwrap();
        let mut target = GlyphTarget::Paint {
            pixmap: &mut pixmap,
            paint: &GlyphPaint::new(&gs, None),
            clip: None,
        };
        let advance = rasterizer
            .render_unicode_text(
                &mut target,
                UnicodeGlyphRun {
                    text: "A",
                    bytes: &[0x20],
                    font_info: Some(&font),
                    pdf_font_name: "synthetic",
                    allow_fallback: false,
                    paint_missing_glyphs: false,
                },
                None,
                Arc::new(crate::fonts::bundled::DEJAVU_SANS.to_vec()),
                0,
                GlyphPlacement {
                    base_transform: Transform::identity(),
                    gs: &gs,
                },
            )
            .unwrap();
        assert!((advance - 34.0).abs() < 0.01, "{advance}");
    }

    /// GH #1631 regression: the reported document's `UniCNS-UCS2-H` Type0
    /// font must translate content-stream character codes to CIDs before
    /// looking up `/W`. `<0054 0068 0065>` is `"The"` under UCS-2: 'T'
    /// (U+0054) is CID 53 (width 698), 'h' (U+0068) is CID 73 (width 531),
    /// 'e' (U+0065) is CID 70 (width 438) — sum 1667/1000 em. At the
    /// document's 18pt font size that is `1667 * 18 / 1000 = 30.006`pt.
    ///
    /// The pre-fix (code-as-CID) computation looks up the codes themselves
    /// as CIDs: 0x54=84 (width 333, coincidentally a valid CID — CID 84 IS
    /// in the table), 0x68=104 and 0x65=101 (neither is a valid CID in this
    /// table, so both fall back to `/DW`=1000) — sum 2333/1000 em, `2333 *
    /// 18 / 1000 = 41.994`pt. That is the exact ~42pt/~30pt split GH #1631
    /// reports. ~keep
    #[test]
    fn measure_text_bytes_predefined_cmap_resolves_code_to_cid_not_the_raw_code() {
        let font = make_uni_cns_ucs2_test_font();
        let mut gs = GraphicsState::new();
        gs.font_size = 18.0;

        let advance = measure_text_bytes(b"\x00T\x00h\x00e", &gs, Some(&font));

        assert!(
            (advance - 30.006).abs() < 0.01,
            "expected the CID-correct ~30.0pt advance for \"The\" under UniCNS-UCS2-H, got {advance}"
        );
        assert!(
            (advance - 41.994).abs() > 1.0,
            "advance must NOT match the pre-fix code-as-CID ~42.0pt result, got {advance}"
        );
    }

    /// GH #1631 regression, `/DW`-fallback half: `\x00a` is 'a' (U+0061),
    /// CID 66 under Adobe-CNS1, width 469/1000 em from the real `/W` array
    /// — NOT the `/DW 1000` fallback the pre-fix code (using raw code 0x61
    /// as the CID, which this document's `/W` array does not cover) would
    /// have produced. At 18pt: correct = `469 * 18 / 1000 = 8.442`pt;
    /// pre-fix = `1000 * 18 / 1000 = 18.0`pt. ~keep
    #[test]
    fn measure_text_bytes_predefined_cmap_pins_the_dw_fallback_half_of_the_bug() {
        let font = make_uni_cns_ucs2_test_font();
        let mut gs = GraphicsState::new();
        gs.font_size = 18.0;

        let advance = measure_text_bytes(b"\x00a", &gs, Some(&font));

        assert!(
            (advance - 8.442).abs() < 0.01,
            "expected the CID-correct ~8.442pt advance ('a' = CID 66, width 469/1000 em), got {advance}"
        );
        assert!(
            (advance - 18.0).abs() > 1.0,
            "advance must NOT match the pre-fix /DW-fallback ~18.0pt result, got {advance}"
        );
    }

    const DEJAVU_SANS: &[u8] = include_bytes!("../fonts/assets/DejaVuSans.ttf");

    fn dejavu_gid(ch: u8) -> u16 {
        OutlineFace::new(DEJAVU_SANS, 0)
            .and_then(|face| face.cmap_byte_to_gid(ch))
            .expect("DejaVu maps ASCII")
    }

    /// Bounding boxes, in glyph space, of every outline `render_cid_direct` paints for `bytes`.
    fn painted_bounds(font: &FontInfo, bytes: &[u8]) -> Vec<(f32, f32, f32, f32)> {
        let rasterizer = TextRasterizer::with_fontdb(Arc::new(fontdb::Database::new()));
        let gs = GraphicsState {
            font_size: 24.0,
            ..Default::default()
        };
        let mut bounds = Vec::new();
        let mut visit = |path: &tiny_skia::Path, _glyph: Transform, _user: Transform| {
            let b = path.bounds();
            bounds.push((b.left(), b.top(), b.right(), b.bottom()));
        };
        let mut target = GlyphTarget::Visit(&mut visit);
        rasterizer
            .render_cid_direct(
                &mut target,
                bytes,
                font,
                DEJAVU_SANS,
                0,
                GlyphPlacement {
                    base_transform: Transform::identity(),
                    gs: &gs,
                },
            )
            .expect("render");
        bounds
    }

    #[test]
    fn render_cid_direct_resolves_a_predefined_cmap_code_to_its_cid_before_the_gid_lookup() {
        let mut font = make_uni_cns_ucs2_test_font();
        let cid = usize::from(font.code_to_cid(0x54));
        assert_ne!(cid, 0x54, "fixture must have a code that differs from its CID");
        let (gid_a, gid_w) = (dejavu_gid(b'A'), dejavu_gid(b'W'));
        let mut map = vec![0u16; 0x100];
        map[cid] = gid_a;
        map[0x54] = gid_w;
        font.cid_to_gid_map = Some(crate::fonts::CIDToGIDMap::Explicit(map));

        let mut by_gid = make_uni_cns_ucs2_test_font();
        by_gid.encoding = Encoding::Identity;
        by_gid.cid_to_gid_map = Some(crate::fonts::CIDToGIDMap::Identity);
        let expected = painted_bounds(&by_gid, &gid_a.to_be_bytes());
        assert_eq!(expected.len(), 1);

        assert_eq!(painted_bounds(&font, b"\x00T"), expected);
    }

    #[test]
    fn render_cid_direct_paints_no_glyph_for_a_cid_missing_from_the_charset() {
        let mut font = make_uni_cns_ucs2_test_font();
        font.encoding = Encoding::Identity;
        font.cid_to_gid_map = None;
        let absent_cid = dejavu_gid(b'A');
        font.cff_cid_to_gid = Some(HashMap::from([(100, dejavu_gid(b'B')), (200, dejavu_gid(b'W'))]));
        assert!(!font.cff_cid_to_gid.as_ref().unwrap().contains_key(&absent_cid));

        assert!(painted_bounds(&font, &absent_cid.to_be_bytes()).is_empty());

        let present = painted_bounds(&font, &100u16.to_be_bytes());
        assert_eq!(present.len(), 1, "a CID the charset names still paints");
    }

    #[test]
    fn render_cid_direct_keeps_utf8_segmentation_for_a_utf8_named_cmap_without_a_codespace() {
        let mut font = make_uni_cns_ucs2_test_font();
        font.encoding = Encoding::Standard("Custom-UTF8-H".to_string());
        font.embedded_cid_map = Some(Arc::new(
            crate::fonts::cid_cmap::parse_cid_cmap(b"1 begincidchar\n<E4B8AD> 100\nendcidchar\n").unwrap(),
        ));
        let mut map = vec![0u16; 0x100];
        map[100] = dejavu_gid(b'A');
        font.cid_to_gid_map = Some(crate::fonts::CIDToGIDMap::Explicit(map));

        assert_eq!(painted_bounds(&font, "\u{4E2D}".as_bytes()).len(), 1);
    }

    /// Identity-H/V non-regression: CID == code is the common case (it is
    /// presumably why GH #1631 went unnoticed for so long) and must be
    /// completely unaffected by routing codes through `code_to_cid`. Two
    /// horizontal Identity-H CIDs `<0001 0002>` at font size 12, DW 1000 ⇒
    /// `(1000 + 1000) * 12 / 1000 = 24.0`.
    #[test]
    fn measure_text_bytes_identity_h_is_unaffected_by_code_to_cid() {
        let mut font = make_vertical_test_font();
        font.wmode = 0;

        let mut gs = GraphicsState::new();
        gs.font_size = 12.0;
        gs.text_wmode = 0;

        let bytes: &[u8] = &[0x00, 0x01, 0x00, 0x02];
        let advance = measure_text_bytes(bytes, &gs, Some(&font));

        assert!(
            (advance - 24.0).abs() < 0.01,
            "Identity-H advance must be unchanged: expected 24.0, got {advance}"
        );
    }

    /// `measure_text_bytes` must return |w1y * font_size / 1000| per glyph
    /// in vertical mode — independent of the horizontal width, which would
    /// drive the answer in WMode 0. Two-byte Identity-V CIDs `<0001 0002>`
    /// at font size 12 advance by `|-1000 * 12 / 1000| * 2 = 24.0`.
    #[test]
    fn measure_text_bytes_advances_along_y_in_vertical_mode() {
        let font = make_vertical_test_font();
        let mut gs = GraphicsState::new();
        gs.font_size = 12.0;
        gs.text_wmode = 1;

        let bytes: &[u8] = &[0x00, 0x01, 0x00, 0x02];
        let advance = measure_text_bytes(bytes, &gs, Some(&font));

        // |w1y| = 1000, two glyphs, font size 12 ⇒ 24.0 magnitude. ~keep
        assert!(
            (advance.abs() - 24.0).abs() < 0.01,
            "expected ~|24.0| advance in vertical mode, got {}",
            advance
        );
        // Sign: w1y is negative, so the displacement is negative. ~keep
        assert!(
            advance < 0.0,
            "vertical advance must be negative (spec default w1y = -1000), got {}",
            advance
        );
    }

    /// Same font in horizontal mode (toggle wmode to 0) advances by the
    /// horizontal width — `1000 * 12 / 1000 = 12` per glyph, total 24.
    #[test]
    fn measure_text_bytes_advances_along_x_in_horizontal_mode() {
        let font = make_vertical_test_font();
        let mut gs = GraphicsState::new();
        gs.font_size = 12.0;
        gs.text_wmode = 0;

        let bytes: &[u8] = &[0x00, 0x01, 0x00, 0x02];
        let advance = measure_text_bytes(bytes, &gs, Some(&font));

        assert!(
            (advance - 24.0).abs() < 0.01,
            "expected ~24.0 advance in horizontal mode, got {}",
            advance
        );
        assert!(advance > 0.0, "horizontal advance must be positive");
    }

    /// `measure_text_bytes` MUST NOT apply Tz (horizontal scaling) to
    /// vertical w1y advances. Per ISO 32000-1 §9.4.4 the vertical formula
    /// is `ty = w1y * Tfs + Tc + Tw` with no Th factor; §9.3.4 defines Tz
    /// as glyph stretching along the horizontal direction only.
    #[test]
    fn measure_text_bytes_ignores_tz_in_vertical_mode() {
        let font = make_vertical_test_font();
        let mut gs = GraphicsState::new();
        gs.font_size = 12.0;
        gs.text_wmode = 1;
        gs.horizontal_scaling = 200.0;

        let bytes: &[u8] = &[0x00, 0x01];
        let advance = measure_text_bytes(bytes, &gs, Some(&font));

        // |w1y * fs / 1000| = 12.0 (NOT 24.0 — Tz must not apply). ~keep
        assert!(
            (advance.abs() - 12.0).abs() < 0.01,
            "Tz=200 must NOT scale vertical advance: expected 12, got {}",
            advance.abs()
        );
    }

    /// Char spacing (Tc) and word spacing (Tw) in vertical mode also
    /// ignore Tz per §9.4.4.
    #[test]
    fn measure_text_bytes_vertical_tc_tw_skip_tz() {
        let font = make_vertical_test_font();
        let mut gs = GraphicsState::new();
        gs.font_size = 12.0;
        gs.text_wmode = 1;
        gs.horizontal_scaling = 200.0;
        gs.char_space = 3.0;

        // Single CID: advance = w1y*fs/1000 + Tc = -12 + 3 = -9 (Tz ignored)
        // If Tz applied, the result would be (-12 + 3) * 2 = -18. ~keep
        let bytes: &[u8] = &[0x00, 0x01];
        let advance = measure_text_bytes(bytes, &gs, Some(&font));
        assert!(
            ((-advance) - 9.0).abs() < 0.01,
            "vertical Tc must NOT pick up Tz: expected -9, got {}",
            advance
        );
    }

    /// Minimal simple (non-Type0) FontInfo for word-spacing tests — every
    /// content byte is inherently single-byte, so `get_byte_mode` always
    /// resolves to `ByteMode::OneByte` for it.
    fn make_simple_test_font() -> FontInfo {
        let mut font = make_vertical_test_font();
        font.subtype = "Type1".to_string();
        font.encoding = Encoding::Standard("WinAnsiEncoding".to_string());
        font.cid_to_gid_map = None;
        font.cid_font_type = None;
        font.wmode = 0;
        font
    }

    /// Per ISO 32000-1:2008 §9.3.3, Tw applies only to the single-byte
    /// character code 32 — never to the byte value 32 inside a multi-byte
    /// code. A 2-byte Identity CID `<0020>` (code 32, but a 2-byte code)
    /// must NOT receive word spacing, even though the raw code equals 32.
    #[test]
    fn measure_text_bytes_skips_tw_for_multibyte_cid_32() {
        let font = make_vertical_test_font();
        let mut gs = GraphicsState::new();
        gs.font_size = 12.0;
        gs.text_wmode = 0;
        gs.word_space = 100.0;

        let bytes: &[u8] = &[0x00, 0x20];
        let advance = measure_text_bytes(bytes, &gs, Some(&font));

        // Glyph width only (1000/1000 * 12 = 12); Tw must be excluded. ~keep
        assert!(
            (advance - 12.0).abs() < 0.01,
            "Tw must not apply to a 2-byte CID 32, expected 12.0, got {}",
            advance
        );
    }

    /// Control for the test above: a *simple* font's single-byte code 32
    /// is exactly the case §9.3.3 targets, so Tw must still apply there.
    #[test]
    fn measure_text_bytes_applies_tw_for_single_byte_code_32() {
        let font = make_simple_test_font();
        let mut gs = GraphicsState::new();
        gs.font_size = 12.0;
        gs.text_wmode = 0;
        gs.word_space = 100.0;

        let bytes: &[u8] = &[0x20];
        let advance = measure_text_bytes(bytes, &gs, Some(&font));

        // Glyph width (12.0) + Tw (100.0) = 112.0. ~keep
        assert!(
            (advance - 112.0).abs() < 0.01,
            "Tw must apply to a single-byte code 32, expected 112.0, got {}",
            advance
        );
    }

    /// Two-glyph TJ array under WMode 1 reports the same magnitude as the
    /// sum of per-glyph w1y * fs / 1000 — proving `measure_tj_array`
    /// inherits `measure_text_bytes`' axis awareness rather than treating
    /// the scalar as horizontal.
    #[test]
    fn measure_tj_array_aggregates_vertical_advance() {
        use crate::content::TextElement;

        let font = make_vertical_test_font();
        let mut font_cache: HashMap<String, Arc<crate::fonts::FontInfo>> = HashMap::new();
        font_cache.insert("F1".to_string(), Arc::new(font));

        let mut gs = GraphicsState::new();
        gs.font_size = 12.0;
        gs.text_wmode = 1;
        gs.font_name = Some("F1".to_string());

        let rasterizer = TextRasterizer::new();
        let array = vec![
            TextElement::String(vec![0x00, 0x01]),
            // -250 offset shifts the cursor forward (negative in y for V). ~keep
            TextElement::Offset(-250.0),
            TextElement::String(vec![0x00, 0x02]),
        ];
        let total = rasterizer.measure_tj_array(&array, &gs, &font_cache);

        // Two glyphs: 2 * (w1y * fs / 1000) = 2 * -12 = -24
        // Offset:    -(-250)/1000 * 12 = +3
        // Total:     -21 ~keep
        assert!(
            (total - (-21.0)).abs() < 0.01,
            "measure_tj_array total should be -21 in vertical mode, got {}",
            total
        );
    }

    /// The advance returned by the CJK substitution paint path must include
    /// Th (horizontal scaling) per ISO 32000-1 §9.4.4
    /// (`tx = ((w0·Tfs)+Tc+Tw)·Th`), matching `measure_text_bytes` — which
    /// the same function falls back to when the bundled face is unavailable.
    /// Halving Tz must halve the returned advance.
    #[cfg(feature = "cjk-render-fallback")]
    #[test]
    fn substituted_cjk_advance_applies_horizontal_scaling() {
        let mut font = make_vertical_test_font();
        font.wmode = 0;
        font.cjk_substitution = Some(crate::fonts::predefined_cidfont::CharacterCollection::AdobeJapan1);

        let rasterizer = TextRasterizer::with_fontdb(std::sync::Arc::new(fontdb::Database::new()));
        let mut pixmap = Pixmap::new(16, 16).expect("pixmap");
        // CID 1200 (一) twice — default width 1000 ⇒ 10 pt per glyph at Tfs 10. ~keep
        let bytes: &[u8] = &[0x04, 0xB0, 0x04, 0xB0];

        let advance_at = |h_scaling: f32, pixmap: &mut Pixmap| {
            let mut gs = GraphicsState::new();
            gs.font_size = 10.0;
            gs.text_wmode = 0;
            gs.horizontal_scaling = h_scaling;
            let mut target = GlyphTarget::Paint {
                pixmap,
                paint: &GlyphPaint::new(&gs, None),
                clip: None,
            };
            rasterizer
                .render_substituted_cjk(
                    &mut target,
                    bytes,
                    &font,
                    crate::fonts::predefined_cidfont::CharacterCollection::AdobeJapan1,
                    Transform::identity(),
                    &gs,
                )
                .expect("substituted render")
        };

        let full = advance_at(100.0, &mut pixmap);
        let half = advance_at(50.0, &mut pixmap);

        assert!((full - 20.0).abs() < 0.01, "Th=100% advance should be 20.0, got {full}");
        assert!(
            (half - 10.0).abs() < 0.01,
            "Th=50% must halve the returned advance (§9.4.4 tx·Th): got {half}, full was {full}"
        );
    }
}

#[cfg(test)]
#[path = "text_rasterizer_tz_tests.rs"]
mod tz_route_tests;
