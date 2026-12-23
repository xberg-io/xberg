//! DOC character scripts from authoritative CHPX runs and piece properties. ~keep

use super::{DOC_WARNING_SOURCE, normalized_doc_character, papx};
use crate::error::{Result, XbergError};
use crate::extractors::security::SecurityBudget;
use crate::types::{AnnotationKind, ProcessingWarning, TextAnnotation};

#[path = "style_scripts.rs"]
mod style_scripts;

const CHPX_PAIR: usize = 12;
const PAGE_BYTES: usize = 512;
const PAGE_MASK: u32 = 0x003f_ffff;
const SPRM_C_ISS: u16 = 0x2a48;
const SPRM_C_ISTD: u16 = 0x4a30;
const SPRM_C_PLAIN: u16 = 0x2a33;
const SPRM_C_F_RMARK_DEL: u16 = 0x0800;
const SPRM_C_F_VANISH: u16 = 0x083c;

/// A `ToggleOperand` ([MS-DOC] 2.9.322), the operand of `sprmCFVanish`: off, on, the
/// style's value, or the opposite of the style's value. ~keep
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Toggle {
    Off,
    On,
    LikeStyle,
    UnlikeStyle,
}

impl Toggle {
    pub(super) fn decode(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Off),
            1 => Some(Self::On),
            0x80 => Some(Self::LikeStyle),
            0x81 => Some(Self::UnlikeStyle),
            _ => None,
        }
    }

    /// The value this operand sets over the value `inherited` from the styles.
    pub(super) fn apply(self, inherited: bool) -> bool {
        match self {
            Self::Off => false,
            Self::On => true,
            Self::LikeStyle => inherited,
            Self::UnlikeStyle => !inherited,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Script {
    #[default]
    Normal,
    Superscript,
    Subscript,
}

pub(super) fn compact_prm_script(prm: u16) -> Option<Script> {
    const COMPLEX_FLAG: u16 = 1;
    const ISPRM_MASK: u16 = 0x7f;
    const ISPRM_C_ISS: u16 = 0x68;
    if prm & COMPLEX_FLAG != 0 || (prm >> 1) & ISPRM_MASK != ISPRM_C_ISS {
        return None;
    }
    match prm >> 8 {
        0 => Some(Script::Normal),
        1 => Some(Script::Superscript),
        2 => Some(Script::Subscript),
        _ => None,
    }
}

/// `sprmCFRMarkDel` carried by a compact `Prm0` (`isprm` 0x41, [MS-DOC] 2.9.215), whose
/// `val` byte is the Bool8 operand. ~keep
pub(super) fn compact_prm_deleted(prm: u16) -> Option<bool> {
    const ISPRM_C_F_RMARK_DEL: u16 = 0x41;
    if prm & 1 != 0 || (prm >> 1) & 0x7f != ISPRM_C_F_RMARK_DEL {
        return None;
    }
    decode_deleted((prm >> 8) as u8)
}

/// The deletion a piece's `Prm` sets: compact (`Prm0`) or an index into the CLX property groups.
pub(super) fn piece_deleted_override(prm: u16, groups: &[Option<bool>]) -> Option<bool> {
    if prm & 1 == 0 {
        return compact_prm_deleted(prm);
    }
    groups.get(usize::from(prm >> 1)).copied().flatten()
}

#[derive(Clone, Copy)]
pub(super) enum ScriptProperty {
    Unchanged,
    Override(Script),
    Malformed,
}

struct ScriptRun {
    start: u32,
    end: u32,
    effect: ScriptEffect,
}

#[derive(Clone, Copy, Default)]
struct ScriptEffect {
    character_style: Option<u16>,
    script: Option<Script>,
    /// `sprmCFRMarkDel`: the run is a tracked deletion. ~keep
    deleted: Option<bool>,
    /// `sprmCFVanish`: the run is hidden text. ~keep
    vanish: Option<Toggle>,
}

#[derive(Default)]
pub(super) struct ScriptIndex {
    runs: Vec<ScriptRun>,
    styles: style_scripts::StyleScripts,
    paragraphs: papx::ParagraphListIndex,
}

impl ScriptIndex {
    pub(super) fn read(
        word: &[u8],
        table: &[u8],
        pairs: usize,
        budget: &mut SecurityBudget,
        warnings: &mut Vec<ProcessingWarning>,
    ) -> Result<Self> {
        let inherited = Self {
            styles: style_scripts::StyleScripts::read(word, table, pairs, budget, warnings)?,
            // Character styles only need the inline istd.
            paragraphs: papx::ParagraphListIndex::build(word, table, pairs, None, budget)?,
            ..Self::default()
        };
        let declared = pairs.checked_sub(2).and_then(|offset| word.get(offset..pairs));
        if !declared.is_some_and(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]) as usize > CHPX_PAIR) {
            return Ok(inherited);
        }
        let Some((offset, length)) = papx::read_fc_lcb(word, pairs, CHPX_PAIR) else {
            return Ok(inherited);
        };
        if length == 0 {
            return Ok(inherited);
        }
        let bte = offset.checked_add(length).and_then(|end| table.get(offset..end));
        if let Some(bte) = bte
            && let Some(mut index) = Self::from_bte(word, bte, budget)?
        {
            index.styles = inherited.styles;
            index.paragraphs = inherited.paragraphs;
            return Ok(index);
        }
        crate::core::diagnostics::push_warning(
            warnings,
            DOC_WARNING_SOURCE,
            "Malformed DOC character properties were ignored; paragraph text was preserved",
        );
        Ok(inherited)
    }

    fn from_bte(word: &[u8], bte: &[u8], budget: &mut SecurityBudget) -> Result<Option<Self>> {
        if bte.len() < 12 || !(bte.len() - 4).is_multiple_of(8) {
            return Ok(None);
        }
        let count = (bte.len() - 4) / 8;
        let mut index = Self::default();
        for row in 0..count {
            step(budget)?;
            let (start, end) = (dword(bte, row * 4), dword(bte, (row + 1) * 4));
            if start >= end {
                return Ok(None);
            }
            let page = dword(bte, 4 * (count + 1 + row)) & PAGE_MASK;
            let page = (page as usize).checked_mul(PAGE_BYTES);
            let fkp = page.and_then(|offset| offset.checked_add(PAGE_BYTES).and_then(|end| word.get(offset..end)));
            let Some(fkp) = fkp else { return Ok(None) };
            if !index.read_page(fkp, start, end, budget)? {
                return Ok(None);
            }
        }
        Ok(Some(index))
    }

    fn read_page(&mut self, fkp: &[u8], first: u32, last: u32, budget: &mut SecurityBudget) -> Result<bool> {
        let count = usize::from(fkp[PAGE_BYTES - 1]);
        let header = 4 * (count + 1) + count;
        if header > PAGE_BYTES - 1 {
            return Ok(false);
        }
        for row in 0..count {
            step(budget)?;
            let (start, end) = (dword(fkp, row * 4), dword(fkp, (row + 1) * 4));
            if start >= end {
                return Ok(false);
            }
            let offset = usize::from(fkp[4 * (count + 1) + row]) * 2;
            let effect = if offset == 0 {
                ScriptEffect::default()
            } else {
                if offset < header || offset >= PAGE_BYTES - 1 {
                    return Ok(false);
                }
                let length = usize::from(fkp[offset]);
                let Some(properties) = fkp
                    .get(offset + 1..offset + 1 + length)
                    .filter(|_| offset + 1 + length < PAGE_BYTES)
                else {
                    return Ok(false);
                };
                let Some(effect) = script_effect(properties, budget)? else {
                    return Ok(false);
                };
                effect
            };
            let (start, end) = (start.max(first), end.min(last));
            if start < end
                && (effect.script.is_some()
                    || effect.character_style.is_some()
                    || effect.deleted.is_some()
                    || effect.vanish.is_some())
            {
                step(budget)?;
                self.runs.push(ScriptRun { start, end, effect });
            }
        }
        Ok(true)
    }

    fn effect_at(&self, fc_end: u32) -> ScriptEffect {
        let next = self.runs.partition_point(|run| run.start < fc_end);
        next.checked_sub(1)
            .and_then(|row| self.runs.get(row))
            .filter(|run| fc_end <= run.end)
            .map_or(ScriptEffect::default(), |run| run.effect)
    }

    pub(super) fn at(&self, fc_end: u32) -> Script {
        let paragraph = self
            .styles
            .at(self.paragraphs.style_for_character_end(fc_end))
            .unwrap_or_default();
        let effect = self.effect_at(fc_end);
        effect.script.unwrap_or_else(|| {
            effect
                .character_style
                .and_then(|style| self.styles.at(style))
                .unwrap_or(paragraph)
        })
    }

    /// Whether the character ending at `fc_end` is a tracked deletion in its CHPX run.
    pub(super) fn is_deleted(&self, fc_end: u32) -> Option<bool> {
        self.effect_at(fc_end).deleted
    }

    /// The hidden-text state its styles give the character ending at `fc_end`, and the
    /// `sprmCFVanish` of its CHPX run, if any.
    ///
    /// Hidden text is a toggle: the paragraph style and the character style each flip it
    /// when their own resolved value is on, as `w:vanish` does in DOCX.
    pub(super) fn hidden_text(&self, fc_end: u32) -> (bool, Option<Toggle>) {
        let effect = self.effect_at(fc_end);
        let paragraph = self.styles.hidden(self.paragraphs.style_for_character_end(fc_end));
        let character = effect.character_style.is_some_and(|style| self.styles.hidden(style));
        (paragraph != character, effect.vanish)
    }
}

fn dword(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("validated DOC property table"),
    )
}

fn step(budget: &mut SecurityBudget) -> Result<()> {
    budget.step().map_err(|error| XbergError::validation(error.to_string()))
}

fn script_effect(mut properties: &[u8], budget: &mut SecurityBudget) -> Result<Option<ScriptEffect>> {
    let mut effect = ScriptEffect::default();
    while !properties.is_empty() {
        step(budget)?;
        let Some(opcode) = properties.get(..2) else {
            return Ok(None);
        };
        let opcode = u16::from_le_bytes([opcode[0], opcode[1]]);
        properties = &properties[2..];
        let Some(length) = papx::sprm_operand_length(opcode, properties) else {
            return Ok(None);
        };
        let Some(operand) = properties.get(..length) else {
            return Ok(None);
        };
        match opcode {
            SPRM_C_ISS => effect.script = Some(decode_script(operand[0])),
            SPRM_C_ISTD => {
                effect = ScriptEffect {
                    character_style: Some(u16::from_le_bytes([operand[0], operand[1]])),
                    script: None,
                    deleted: effect.deleted,
                    vanish: None,
                }
            }
            SPRM_C_PLAIN => {
                effect = ScriptEffect {
                    character_style: None,
                    script: None,
                    deleted: effect.deleted,
                    vanish: None,
                }
            }
            SPRM_C_F_RMARK_DEL => effect.deleted = decode_deleted(operand[0]),
            SPRM_C_F_VANISH => effect.vanish = Toggle::decode(operand[0]),
            _ => {}
        }
        properties = &properties[length..];
    }
    Ok(Some(effect))
}

/// Bool8 operand: 0 and 1 are explicit; 0x80 (style value) and 0x81 (negated style
/// value) leave a tracked deletion off and on respectively since styles never delete. ~keep
fn decode_deleted(value: u8) -> Option<bool> {
    match value {
        0 | 0x80 => Some(false),
        1 | 0x81 => Some(true),
        _ => None,
    }
}

/// The last `sprmCFRMarkDel` in a piece's property group, if any. Malformed groups
/// are reported by [`piece_script_property`] and yield `None` here.
pub(super) fn piece_deleted_property(mut properties: &[u8]) -> Option<bool> {
    let mut deleted = None;
    while !properties.is_empty() {
        let opcode = u16::from_le_bytes([*properties.first()?, *properties.get(1)?]);
        properties = &properties[2..];
        let length = papx::sprm_operand_length(opcode, properties)?;
        let operand = properties.get(..length)?;
        if opcode == SPRM_C_F_RMARK_DEL {
            deleted = decode_deleted(operand[0]).or(deleted);
        }
        properties = &properties[length..];
    }
    deleted
}

/// The hidden-text state a piece's property group sets, if any: its last `sprmCFVanish`, or
/// the styles' value after a `sprmCPlain` reset. Malformed groups are reported by
/// [`piece_script_property`] and yield `None` here.
pub(super) fn piece_vanish_property(mut properties: &[u8]) -> Option<Toggle> {
    let mut vanish = None;
    while !properties.is_empty() {
        let opcode = u16::from_le_bytes([*properties.first()?, *properties.get(1)?]);
        properties = &properties[2..];
        let length = papx::sprm_operand_length(opcode, properties)?;
        let operand = properties.get(..length)?;
        match opcode {
            SPRM_C_F_VANISH => vanish = Toggle::decode(operand[0]).or(vanish),
            SPRM_C_PLAIN => vanish = Some(Toggle::LikeStyle),
            _ => {}
        }
        properties = &properties[length..];
    }
    vanish
}

/// The `sprmCFVanish` a piece's `Prm` sets through the CLX property groups. A compact
/// `Prm0` is not read for it.
pub(super) fn piece_vanish_override(prm: u16, groups: &[Option<Toggle>]) -> Option<Toggle> {
    if prm & 1 == 0 {
        return None;
    }
    groups.get(usize::from(prm >> 1)).copied().flatten()
}

fn decode_script(value: u8) -> Script {
    match value {
        1 => Script::Superscript,
        2 => Script::Subscript,
        _ => Script::Normal,
    }
}

pub(super) fn piece_script_property(mut properties: &[u8], budget: &mut SecurityBudget) -> Result<ScriptProperty> {
    let mut script = None;
    while !properties.is_empty() {
        step(budget)?;
        let Some(opcode) = properties.get(..2) else {
            return Ok(ScriptProperty::Malformed);
        };
        let opcode = u16::from_le_bytes([opcode[0], opcode[1]]);
        properties = &properties[2..];
        let Some(length) = papx::sprm_operand_length(opcode, properties) else {
            return Ok(ScriptProperty::Malformed);
        };
        let Some(operand) = properties.get(..length) else {
            return Ok(ScriptProperty::Malformed);
        };
        if opcode == SPRM_C_ISS {
            script = Some(decode_script(operand[0]));
        }
        properties = &properties[length..];
    }
    Ok(script.map_or(ScriptProperty::Unchanged, ScriptProperty::Override))
}

pub(super) fn normalize(
    raw: &str,
    scripts: &[Script],
    budget: &mut SecurityBudget,
) -> Result<(String, Vec<TextAnnotation>)> {
    if raw.chars().count() != scripts.len() {
        return Err(XbergError::parsing("DOC character-property alignment is invalid"));
    }
    let mut text = String::new();
    let mut annotations = Vec::new();
    let mut newlines = 0;
    for (character, script) in raw.chars().zip(scripts) {
        step(budget)?;
        let Some(character) = normalized_doc_character(character) else {
            continue;
        };
        newlines = if character == '\n' { newlines + 1 } else { 0 };
        if newlines > 2 {
            continue;
        }
        budget
            .account_text(character.len_utf8())
            .map_err(|error| XbergError::validation(error.to_string()))?;
        let start =
            u32::try_from(text.len()).map_err(|_| XbergError::validation("DOC annotation offset exceeds u32"))?;
        text.push(character);
        let end = u32::try_from(text.len()).map_err(|_| XbergError::validation("DOC annotation offset exceeds u32"))?;
        append_annotation(&mut annotations, *script, start, end, budget)?;
    }
    let leading = (text.len() - text.trim_start().len()) as u32;
    let length = text.trim().len() as u32;
    for annotation in &mut annotations {
        annotation.start = annotation.start.saturating_sub(leading).min(length);
        annotation.end = annotation.end.saturating_sub(leading).min(length);
    }
    annotations.retain(|annotation| annotation.start < annotation.end);
    Ok((text.trim().to_owned(), annotations))
}

fn append_annotation(
    annotations: &mut Vec<TextAnnotation>,
    script: Script,
    start: u32,
    end: u32,
    budget: &mut SecurityBudget,
) -> Result<()> {
    let kind = match script {
        Script::Normal => return Ok(()),
        Script::Superscript => AnnotationKind::Superscript,
        Script::Subscript => AnnotationKind::Subscript,
    };
    if let Some(last) = annotations.last_mut()
        && last.end == start
        && last.kind == kind
    {
        last.end = end;
    } else {
        step(budget)?;
        annotations.push(TextAnnotation { start, end, kind });
    }
    Ok(())
}
