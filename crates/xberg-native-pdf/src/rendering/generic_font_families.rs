//! Repairs the generic serif and sans-serif families read from fontconfig.
//!
//! `fontdb` takes the first family of the last fontconfig alias for a generic
//! name. urw-base35 ships an alias that prefers the symbol font "Standard
//! Symbols PS" for `serif`, so non-embedded text would be drawn as Greek
//! letters (RazrFalcon/fontdb#97).

use skrifa::raw::TableProvider;
use skrifa::{FontRef, MetadataProvider};

const SERIF_CANDIDATES: [&str; 3] = ["Times New Roman", "Liberation Serif", "DejaVu Serif"];
const SANS_SERIF_CANDIDATES: [&str; 3] = ["Arial", "Liberation Sans", "DejaVu Sans"];

/// Loads the system fonts, then replaces a generic family that cannot draw Latin text.
pub(super) fn load_system_fonts(db: &mut fontdb::Database) {
    db.load_system_fonts();
    replace_symbol_families(db);
}

/// A generic family that resolves to a symbol font becomes the first installed
/// text candidate, or an empty name that matches no face. A family that is not
/// installed is left alone: queries already skip it.
///
/// Only serif and sans-serif are checked, the generic families the renderer
/// queries, and each family is judged by its regular face.
fn replace_symbol_families(db: &mut fontdb::Database) {
    if is_text_face(db, fontdb::Family::Serif) == Some(false) {
        let family = first_text_family(db, &SERIF_CANDIDATES);
        db.set_serif_family(family);
    }
    if is_text_face(db, fontdb::Family::SansSerif) == Some(false) {
        let family = first_text_family(db, &SANS_SERIF_CANDIDATES);
        db.set_sans_serif_family(family);
    }
}

fn first_text_family(db: &fontdb::Database, candidates: &[&str]) -> String {
    let found = candidates
        .iter()
        .find(|name| is_text_face(db, fontdb::Family::Name(name)) == Some(true));
    found.map_or_else(String::new, |name| (*name).to_string())
}

/// Whether the face `family` resolves to maps Latin letters and does not declare
/// itself symbolic. `None` if no face resolves or it cannot be read.
fn is_text_face(db: &fontdb::Database, family: fontdb::Family<'_>) -> Option<bool> {
    let id = db.query(&fontdb::Query {
        families: &[family],
        ..fontdb::Query::default()
    })?;
    db.with_face_data(id, |data, index| {
        let font = FontRef::from_index(data, index).ok()?;
        // Symbol fonts map ASCII to their own glyphs, so coverage alone is not enough:
        // OS/2 family class 12 is "symbolic" and PANOSE family type 5 is "Latin symbol". ~keep
        let symbolic = font
            .os2()
            .is_ok_and(|os2| os2.s_family_class() >> 8 == 12 || os2.panose_10().first() == Some(&5));
        let charmap = font.charmap();
        Some(!symbolic && charmap.map('A').is_some() && charmap.map('a').is_some())
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT_FONT: &[u8] = crate::fonts::bundled::DEJAVU_SANS;
    /// Stands in for a symbol font: it maps no Latin letters.
    const NO_LATIN_FONT: &[u8] = include_bytes!("../fonts/assets/NotoEmoji-Regular.ttf");

    fn database(fonts: &[&[u8]]) -> fontdb::Database {
        let mut db = fontdb::Database::new();
        for font in fonts {
            db.load_font_data(font.to_vec());
        }
        db
    }

    /// `font` with its OS/2 `sFamilyClass` set to the "symbolic" class.
    fn declared_symbolic(font: &[u8]) -> Vec<u8> {
        let mut bytes = font.to_vec();
        let tables = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
        let record = (0..tables)
            .map(|table| 12 + table * 16)
            .find(|&record| &bytes[record..record + 4] == b"OS/2")
            .expect("OS/2 table");
        let offset = u32::from_be_bytes(bytes[record + 8..record + 12].try_into().expect("offset")) as usize;
        bytes[offset + 30] = 12;
        bytes
    }

    #[test]
    fn a_generic_family_without_latin_letters_is_replaced() {
        let mut db = database(&[NO_LATIN_FONT, TEXT_FONT]);
        db.set_serif_family("Noto Emoji");
        db.set_sans_serif_family("Noto Emoji");

        replace_symbol_families(&mut db);

        assert_eq!(db.family_name(&fontdb::Family::SansSerif), "DejaVu Sans");
        assert_eq!(
            db.family_name(&fontdb::Family::Serif),
            "",
            "no serif candidate is installed"
        );
    }

    #[test]
    fn a_generic_family_declared_symbolic_is_replaced() {
        let symbolic = declared_symbolic(TEXT_FONT);
        let mut db = database(&[&symbolic]);
        db.set_sans_serif_family("DejaVu Sans");

        replace_symbol_families(&mut db);

        assert_eq!(db.family_name(&fontdb::Family::SansSerif), "");
    }

    #[test]
    fn text_and_missing_generic_families_are_kept() {
        let mut db = database(&[TEXT_FONT]);
        db.set_serif_family("Not Installed");
        db.set_sans_serif_family("DejaVu Sans");

        replace_symbol_families(&mut db);

        assert_eq!(db.family_name(&fontdb::Family::Serif), "Not Installed");
        assert_eq!(db.family_name(&fontdb::Family::SansSerif), "DejaVu Sans");
    }

    /// `FONTCONFIG_FILE` is process-wide, so the lookup runs in a child process.
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
    #[test]
    fn system_generic_families_skip_a_symbol_font_fontconfig_prefers() {
        const CHILD: &str = "XBERG_GENERIC_FAMILY_CHILD";
        const NAME: &str = "system_generic_families_skip_a_symbol_font_fontconfig_prefers";

        if std::env::var_os(CHILD).is_some() {
            let mut db = fontdb::Database::new();
            load_system_fonts(&mut db);
            assert_eq!(db.family_name(&fontdb::Family::SansSerif), "DejaVu Sans");
            assert_eq!(db.family_name(&fontdb::Family::Serif), "");
            return;
        }

        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("symbol.ttf"), NO_LATIN_FONT).expect("write symbol font");
        std::fs::write(dir.path().join("text.ttf"), TEXT_FONT).expect("write text font");
        let config = dir.path().join("fonts.conf");
        let alias = |generic: &str| {
            format!("<alias><family>{generic}</family><prefer><family>Noto Emoji</family></prefer></alias>")
        };
        std::fs::write(
            &config,
            format!(
                "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir>{}{}</fontconfig>",
                quick_xml::escape::escape(dir.path().display().to_string()),
                alias("serif"),
                alias("sans-serif"),
            ),
        )
        .expect("write fontconfig file");

        let (_, module) = module_path!().split_once("::").expect("crate-qualified module path");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([&format!("{module}::{NAME}"), "--exact"])
            .env(CHILD, "1")
            .env("FONTCONFIG_FILE", &config)
            .output()
            .expect("run child test");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");
        assert!(stdout.contains("1 passed"), "the child ran no test: {stdout}");
    }
}
