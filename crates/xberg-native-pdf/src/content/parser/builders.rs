//! Builds a typed [`Operator`] from its name and operands.
//!
//! The object parser and the byte-level text parser hold operands differently. Both build through
//! [`build_from_operands`], so an operator's operand positions and defaults are written once.

use super::FastOperand;
use crate::content::operators::{Operator, TextElement};
use crate::object::Object;

/// The operands of one operator, however a parser holds them. The `take_*` readers move a value out.
pub(super) trait Operands {
    fn count(&self) -> usize;
    fn number(&self, index: usize) -> Option<f32>;
    fn name(&self, index: usize) -> Option<&str>;
    fn take_name(&mut self, index: usize) -> Option<String>;
    fn take_string(&mut self, index: usize) -> Option<Vec<u8>>;
    fn take_array(&mut self, index: usize) -> Option<Vec<TextElement>>;

    /// The `Tr`, `J` or `j` operand as its small code: a real is truncated and a value outside `u8` stops
    /// at the nearer end.
    fn style(&self, index: usize) -> u8 {
        self.number(index).map_or(0, |value| value.clamp(0.0, 255.0) as u8)
    }
}

impl Operands for [Object] {
    fn count(&self) -> usize {
        self.len()
    }

    fn number(&self, index: usize) -> Option<f32> {
        self.get(index).and_then(|object| match object {
            Object::Integer(value) => Some(*value as f32),
            Object::Real(value) => Some(*value as f32),
            _ => None,
        })
    }

    fn name(&self, index: usize) -> Option<&str> {
        self.get(index).and_then(Object::as_name)
    }

    fn take_name(&mut self, index: usize) -> Option<String> {
        match self.get_mut(index) {
            Some(Object::Name(name)) => Some(std::mem::take(name)),
            _ => None,
        }
    }

    fn take_string(&mut self, index: usize) -> Option<Vec<u8>> {
        match self.get_mut(index) {
            Some(Object::String(text)) => Some(std::mem::take(text)),
            _ => None,
        }
    }

    fn take_array(&mut self, index: usize) -> Option<Vec<TextElement>> {
        let Some(Object::Array(array)) = self.get_mut(index) else {
            return None;
        };
        let elements = std::mem::take(array).into_iter().filter_map(|object| match object {
            Object::String(text) => Some(TextElement::String(text)),
            Object::Integer(value) => Some(TextElement::Offset(value as f32)),
            Object::Real(value) => Some(TextElement::Offset(value as f32)),
            _ => None,
        });
        Some(elements.collect())
    }
}

impl Operands for [Option<FastOperand>] {
    fn count(&self) -> usize {
        self.len()
    }

    fn number(&self, index: usize) -> Option<f32> {
        match self.get(index) {
            Some(Some(FastOperand::Number(value))) => Some(*value),
            _ => None,
        }
    }

    fn name(&self, index: usize) -> Option<&str> {
        match self.get(index) {
            Some(Some(FastOperand::Name(name))) => Some(name),
            _ => None,
        }
    }

    fn take_name(&mut self, index: usize) -> Option<String> {
        match self.get_mut(index) {
            Some(Some(FastOperand::Name(name))) => Some(std::mem::take(name)),
            _ => None,
        }
    }

    fn take_string(&mut self, index: usize) -> Option<Vec<u8>> {
        match self.get_mut(index) {
            Some(Some(FastOperand::StringBytes(text))) => Some(std::mem::take(text)),
            _ => None,
        }
    }

    fn take_array(&mut self, index: usize) -> Option<Vec<TextElement>> {
        match self.get_mut(index) {
            Some(Some(FastOperand::TextArray(array))) => Some(std::mem::take(array)),
            _ => None,
        }
    }
}

/// Builds every operator except marked content, whose property list only the object parser can hold.
///
/// `None` for a name that is not one of these, and for a `re` without four numbers.
pub(super) fn build_from_operands<O: Operands + ?Sized>(name: &str, operands: &mut O) -> Option<Operator> {
    build_text_showing_operator(name, operands)
        .or_else(|| build_text_positioning_operator(name, operands))
        .or_else(|| build_text_state_operator(name, operands))
        .or_else(|| build_state_stack_operator(name, operands))
        .or_else(|| build_simple_color_operator(name, operands))
        .or_else(|| build_indexed_color_operator(name, operands))
        .or_else(|| build_page_object_operator(name, operands))
        .or_else(|| build_path_operator(name, operands))
        .or_else(|| build_line_style_operator(name, operands))
        .or_else(|| build_ext_state_operator(name, operands))
}

fn color_components<O: Operands + ?Sized>(operands: &O) -> Vec<f32> {
    (0..operands.count())
        .filter_map(|index| operands.number(index))
        .collect()
}

/// Boxed because the operator that takes it holds a box, which keeps every operator small.
#[allow(clippy::box_collection)]
fn pattern_name<O: Operands + ?Sized>(operands: &O) -> Option<Box<String>> {
    let last = operands.count().saturating_sub(1);
    operands.name(last).map(|name| Box::new(name.to_string()))
}

/// Builds `Td`/`TD`/`Tm`/`T*` operators. `None` if `name` isn't one of these.
fn build_text_positioning_operator<O: Operands + ?Sized>(name: &str, operands: &O) -> Option<Operator> {
    Some(match name {
        "Td" => {
            let tx = operands.number(0).unwrap_or(0.0);
            let ty = operands.number(1).unwrap_or(0.0);
            Operator::Td { tx, ty }
        }
        "TD" => {
            let tx = operands.number(0).unwrap_or(0.0);
            let ty = operands.number(1).unwrap_or(0.0);
            Operator::TD { tx, ty }
        }
        "Tm" => {
            let a = operands.number(0).unwrap_or(1.0);
            let b = operands.number(1).unwrap_or(0.0);
            let c = operands.number(2).unwrap_or(0.0);
            let d = operands.number(3).unwrap_or(1.0);
            let e = operands.number(4).unwrap_or(0.0);
            let f = operands.number(5).unwrap_or(0.0);
            Operator::Tm { a, b, c, d, e, f }
        }
        "T*" => Operator::TStar,
        _ => return None,
    })
}

/// Builds `Tj`/`TJ`/`'`/`"` operators. `None` if `name` isn't one of these.
fn build_text_showing_operator<O: Operands + ?Sized>(name: &str, operands: &mut O) -> Option<Operator> {
    Some(match name {
        "Tj" => {
            let text = operands.take_string(0).unwrap_or_default();
            Operator::Tj { text }
        }
        "TJ" => {
            let array = operands.take_array(0).unwrap_or_default();
            Operator::TJ { array }
        }
        "'" => {
            let text = operands.take_string(0).unwrap_or_default();
            Operator::Quote { text }
        }
        "\"" => {
            let word_space = operands.number(0).unwrap_or(0.0);
            let char_space = operands.number(1).unwrap_or(0.0);
            let text = operands.take_string(2).unwrap_or_default();
            Operator::DoubleQuote {
                word_space,
                char_space,
                text,
            }
        }
        _ => return None,
    })
}

/// Builds `Tc`/`Tw`/`Tz`/`TL`/`Tf`/`Tr`/`Ts` operators. `None` if `name`
/// isn't one of these.
fn build_text_state_operator<O: Operands + ?Sized>(name: &str, operands: &mut O) -> Option<Operator> {
    Some(match name {
        "Tc" => {
            let char_space = operands.number(0).unwrap_or(0.0);
            Operator::Tc { char_space }
        }
        "Tw" => {
            let word_space = operands.number(0).unwrap_or(0.0);
            Operator::Tw { word_space }
        }
        "Tz" => {
            let scale = operands.number(0).unwrap_or(100.0);
            Operator::Tz { scale }
        }
        "TL" => {
            let leading = operands.number(0).unwrap_or(0.0);
            Operator::TL { leading }
        }
        "Tf" => {
            let font = operands.take_name(0).unwrap_or_default();
            let size = operands.number(1).unwrap_or(12.0);
            Operator::Tf { font, size }
        }
        "Tr" => {
            let render = operands.style(0);
            Operator::Tr { render }
        }
        "Ts" => {
            let rise = operands.number(0).unwrap_or(0.0);
            Operator::Ts { rise }
        }
        _ => return None,
    })
}

/// Builds `q`/`Q`/`cm` operators. `None` if `name` isn't one of these.
fn build_state_stack_operator<O: Operands + ?Sized>(name: &str, operands: &O) -> Option<Operator> {
    Some(match name {
        "q" => Operator::SaveState,
        "Q" => Operator::RestoreState,
        "cm" => {
            let a = operands.number(0).unwrap_or(1.0);
            let b = operands.number(1).unwrap_or(0.0);
            let c = operands.number(2).unwrap_or(0.0);
            let d = operands.number(3).unwrap_or(1.0);
            let e = operands.number(4).unwrap_or(0.0);
            let f = operands.number(5).unwrap_or(0.0);
            Operator::Cm { a, b, c, d, e, f }
        }
        _ => return None,
    })
}

/// Builds `rg`/`RG`/`g`/`G`/`k`/`K` operators. `None` if `name` isn't one of
/// these.
fn build_simple_color_operator<O: Operands + ?Sized>(name: &str, operands: &O) -> Option<Operator> {
    Some(match name {
        "rg" => {
            let r = operands.number(0).unwrap_or(0.0);
            let g = operands.number(1).unwrap_or(0.0);
            let b = operands.number(2).unwrap_or(0.0);
            Operator::SetFillRgb { r, g, b }
        }
        "RG" => {
            let r = operands.number(0).unwrap_or(0.0);
            let g = operands.number(1).unwrap_or(0.0);
            let b = operands.number(2).unwrap_or(0.0);
            Operator::SetStrokeRgb { r, g, b }
        }
        "g" => {
            let gray = operands.number(0).unwrap_or(0.0);
            Operator::SetFillGray { gray }
        }
        "G" => {
            let gray = operands.number(0).unwrap_or(0.0);
            Operator::SetStrokeGray { gray }
        }
        "k" => {
            let c = operands.number(0).unwrap_or(0.0);
            let m = operands.number(1).unwrap_or(0.0);
            let y = operands.number(2).unwrap_or(0.0);
            let k = operands.number(3).unwrap_or(0.0);
            Operator::SetFillCmyk { c, m, y, k }
        }
        "K" => {
            let c = operands.number(0).unwrap_or(0.0);
            let m = operands.number(1).unwrap_or(0.0);
            let y = operands.number(2).unwrap_or(0.0);
            let k = operands.number(3).unwrap_or(0.0);
            Operator::SetStrokeCmyk { c, m, y, k }
        }
        _ => return None,
    })
}

/// Builds `cs`/`CS`/`sc`/`SC`/`scn`/`SCN` operators. `None` if `name` isn't
/// one of these.
fn build_indexed_color_operator<O: Operands + ?Sized>(name: &str, operands: &O) -> Option<Operator> {
    Some(match name {
        "cs" => {
            let name = operands.name(0).unwrap_or("DeviceGray").to_string();
            Operator::SetFillColorSpace { name }
        }
        "CS" => {
            let name = operands.name(0).unwrap_or("DeviceGray").to_string();
            Operator::SetStrokeColorSpace { name }
        }
        // The number of components depends on the current colour space. ~keep
        "sc" => Operator::SetFillColor {
            components: color_components(operands),
        },
        "SC" => Operator::SetStrokeColor {
            components: color_components(operands),
        },
        // The last operand may be a name, for a pattern colour space. ~keep
        "scn" => Operator::SetFillColorN {
            components: color_components(operands),
            name: pattern_name(operands),
        },
        "SCN" => Operator::SetStrokeColorN {
            components: color_components(operands),
            name: pattern_name(operands),
        },
        _ => return None,
    })
}

/// Builds `BT`/`ET`/`Do` operators. `None` if `name` isn't one of these.
fn build_page_object_operator<O: Operands + ?Sized>(name: &str, operands: &O) -> Option<Operator> {
    Some(match name {
        "BT" => Operator::BeginText,
        "ET" => Operator::EndText,
        "Do" => {
            // Per ISO 32000-1:2008 §7.8.2, operands "shall immediately precede"
            // their operator and none "shall be left over" once it executes.
            // Do takes exactly one operand (the XObject name); if stray operands
            // accumulated ahead of it (e.g. a dropped/malformed `cm` before this
            // `Do`), the name is still the one immediately preceding the operator,
            // i.e. the LAST element, not necessarily the first. ~keep
            let name = operands
                .name(operands.count().saturating_sub(1))
                .unwrap_or("")
                .to_string();
            Operator::Do { name }
        }
        _ => return None,
    })
}

/// Builds path-construction and path-painting operators (`m`,`l`,`c`,`v`,
/// `y`,`h`,`re`,`S`,`f`,`F`,`f*`,`b`,`b*`,`B`,`B*`,`n`,`W`,`W*`). `None` if
/// `name` isn't one of these.
fn build_path_operator<O: Operands + ?Sized>(name: &str, operands: &O) -> Option<Operator> {
    Some(match name {
        "m" => {
            let x = operands.number(0).unwrap_or(0.0);
            let y = operands.number(1).unwrap_or(0.0);
            Operator::MoveTo { x, y }
        }
        "l" => {
            let x = operands.number(0).unwrap_or(0.0);
            let y = operands.number(1).unwrap_or(0.0);
            Operator::LineTo { x, y }
        }
        "c" => {
            let x1 = operands.number(0).unwrap_or(0.0);
            let y1 = operands.number(1).unwrap_or(0.0);
            let x2 = operands.number(2).unwrap_or(0.0);
            let y2 = operands.number(3).unwrap_or(0.0);
            let x3 = operands.number(4).unwrap_or(0.0);
            let y3 = operands.number(5).unwrap_or(0.0);
            Operator::CurveTo { x1, y1, x2, y2, x3, y3 }
        }
        "v" => {
            // Bézier curve (first control point = current point) ~keep
            let x2 = operands.number(0).unwrap_or(0.0);
            let y2 = operands.number(1).unwrap_or(0.0);
            let x3 = operands.number(2).unwrap_or(0.0);
            let y3 = operands.number(3).unwrap_or(0.0);
            Operator::CurveToV { x2, y2, x3, y3 }
        }
        "y" => {
            // Bézier curve (second control point = end point) ~keep
            let x1 = operands.number(0).unwrap_or(0.0);
            let y1 = operands.number(1).unwrap_or(0.0);
            let x3 = operands.number(2).unwrap_or(0.0);
            let y3 = operands.number(3).unwrap_or(0.0);
            Operator::CurveToY { x1, y1, x3, y3 }
        }
        "h" => Operator::ClosePath,
        "re" => {
            // A rectangle with a missing or non-numeric operand has no defined shape. Defaulting it to zero
            // would make it indistinguishable from a valid empty rectangle, so it is kept as an unknown
            // operator and adds no subpath. ~keep
            let numbers: Option<Vec<f32>> = (0..4).map(|i| operands.number(i)).collect();
            match numbers.as_deref() {
                Some(&[x, y, width, height]) => Operator::Rectangle { x, y, width, height },
                _ => return None,
            }
        }
        "S" => Operator::Stroke,
        "s" => Operator::CloseStroke,
        "f" | "F" => Operator::Fill,
        // ~keep
        "f*" => Operator::FillEvenOdd,
        "b" => Operator::CloseFillStroke,
        "b*" => Operator::CloseFillStrokeEvenOdd,
        "B" => Operator::FillStroke,
        "B*" => Operator::FillStrokeEvenOdd,
        "n" => Operator::EndPath,
        "W" => Operator::ClipNonZero,
        "W*" => Operator::ClipEvenOdd,
        _ => return None,
    })
}

/// Builds `w`/`d`/`J`/`j`/`M`/`ri`/`i` operators. `None` if `name` isn't one
/// of these.
fn build_line_style_operator<O: Operands + ?Sized>(name: &str, operands: &mut O) -> Option<Operator> {
    Some(match name {
        "w" => {
            let width = operands.number(0).unwrap_or(1.0);
            Operator::SetLineWidth { width }
        }
        "d" => {
            // d operator: array phase
            // Example: [3 2] 0 d means 3 on, 2 off, starting at phase 0 ~keep
            let array = operands
                .take_array(0)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|element| match element {
                    TextElement::Offset(value) => Some(value),
                    TextElement::String(_) => None,
                })
                .collect();
            let phase = operands.number(1).unwrap_or(0.0);
            Operator::SetDash { array, phase }
        }
        "J" => {
            // J operator: integer J
            // 0=butt cap, 1=round cap, 2=projecting square cap ~keep
            let cap_style = operands.style(0);
            Operator::SetLineCap { cap_style }
        }
        "j" => {
            // j operator: integer j
            // 0=miter join, 1=round join, 2=bevel join ~keep
            let join_style = operands.style(0);
            Operator::SetLineJoin { join_style }
        }
        "M" => {
            // M operator: number M
            // Miter limit (ratio of miter length to line width) ~keep
            let limit = operands.number(0).unwrap_or(10.0);
            Operator::SetMiterLimit { limit }
        }
        "ri" => {
            // ri operator: name ri
            // Rendering intent: /AbsoluteColorimetric, /RelativeColorimetric, /Saturation, or /Perceptual
            // ~keep
            let intent = operands.name(0).unwrap_or("RelativeColorimetric").to_string();
            Operator::SetRenderingIntent { intent }
        }
        "i" => {
            // i operator: number i
            // Flatness tolerance (0-100) ~keep
            let tolerance = operands.number(0).unwrap_or(1.0);
            Operator::SetFlatness { tolerance }
        }
        _ => return None,
    })
}

/// Builds `gs`/`sh` operators. `None` if `name` isn't one of these.
fn build_ext_state_operator<O: Operands + ?Sized>(name: &str, operands: &O) -> Option<Operator> {
    Some(match name {
        "gs" => {
            let dict_name = operands.name(0).unwrap_or("").to_string();
            Operator::SetExtGState { dict_name }
        }
        "sh" => {
            let name = operands.name(0).unwrap_or("").to_string();
            Operator::PaintShading { name }
        }
        _ => return None,
    })
}

/// Builds `BMC`/`BDC`/`EMC` marked content operators (for tagged PDF
/// structure), ISO 32000-1:2008 §14.6. `None` if `name` isn't one of these.
pub(super) fn build_marked_content_operator(name: &str, operands: &mut [Object]) -> Option<Operator> {
    Some(match name {
        "BMC" => {
            let tag = operands.take_name(0).unwrap_or_default();
            Operator::BeginMarkedContent { tag }
        }
        "BDC" => {
            // Begin marked content with properties: tag properties BDC
            // properties can be a dictionary or a name (reference to /Properties resource) ~keep
            let tag = operands.take_name(0).unwrap_or_default();
            let properties = Box::new(
                operands
                    .get_mut(1)
                    .map_or(Object::Null, |object| std::mem::replace(object, Object::Null)),
            );
            Operator::BeginMarkedContentDict { tag, properties }
        }
        "EMC" => Operator::EndMarkedContent,
        _ => return None,
    })
}
