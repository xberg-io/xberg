use std::collections::HashSet;
use std::error::Error;
use std::path::Path;
use xberg_native_pdf::{PdfDocument, optional_content::ExcludedLayers};

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("missing pinned fixture path")?;
    let document = PdfDocument::from_bytes(std::fs::read(Path::new(&path))?)?;
    assert_eq!(document.page_count()?, 1);

    let chars = document.extract_chars(0)?;
    assert!(!chars.is_empty(), "expected visible text");
    let raw = document.raw_page_spans_with_layers(0, ExcludedLayers::new(), HashSet::new())?;
    assert_eq!(raw.page(), 0);
    assert!(!raw.spans().is_empty(), "expected raw spans");
    println!(
        "radical_page glyphs={} visible_radicals={} raw_spans={} raw_radicals={}",
        chars.len(),
        chars.iter().filter(|glyph| glyph.char == '√').count(),
        raw.spans().len(),
        raw.spans()
            .iter()
            .map(|span| span.text.matches('√').count())
            .sum::<usize>(),
    );
    Ok(())
}
