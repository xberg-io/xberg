//! Content stream parser.
//!
//! This module parses PDF content streams into a sequence of operators.
//! Content streams are fundamentally different from the main PDF structure:
//! they use a postfix notation where operands come before operators.
//!
//! Example content stream:
//! ```text
//! BT
//!   /F1 12 Tf
//!   100 700 Td
//!   (Hello, World!) Tj
//! ET
//! ```

use crate::content::graphics_state::Matrix;
use crate::content::operators::{Operator, TextElement};
use crate::content::skip::{BaseRead, StringEnd, StringEnds, count_scan_steps, literal_string_end, skip_comment};
#[cfg(test)]
use crate::content::skip::{dict_end, hex_string_end};
use crate::error::Result;
use crate::lexer::skip_ws;
use crate::limits::{INTERRUPT_STRIDE, Interrupt, ResourceLimits, check_interrupt_at};
use crate::object::Object;
use crate::parser::parse_object;
use nom::IResult;
use nom::Parser;
use nom::bytes::complete::take_while1;
use nom::character::complete::multispace0;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::ops::ControlFlow;

mod builders;
use builders::{build_from_operands, build_marked_content_operator};

/// The operator cap of the parse functions that take no limit.
const MAX_OPERATORS: usize = crate::limits::DEFAULT_MAX_OPERATORS;

/// Operand stack depth kept per operator; the oldest operands are dropped past it, as a real operand stack would. ~keep
const MAX_OPERANDS: usize = 64;

/// Bytes after `BI` that an inline image dictionary may occupy. A 256-colour CMYK palette in hex is about
/// 2,100 bytes; 4,096 covers valid dictionaries while bounding each malformed one to a fixed read.
const MAX_INLINE_IMAGE_DICTIONARY_BYTES: usize = 4_096;

// The deepest operand stack this thread has held, so a test can prove the cap without timing it. ~keep
#[cfg(test)]
thread_local! {
    static OPERAND_STACK_HIGH_WATER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Maximum consecutive parse errors (byte skips) before bailing out.
///
/// If we skip this many bytes without finding a valid operator, the
/// remaining data is likely junk, not a parseable content stream.
const MAX_CONSECUTIVE_ERRORS: usize = 1024;

/// Emit the operator-cap-exceeded warning. PDF Spec Annex C documents
/// implementation limits.
#[inline]
fn push_operator_cap_warning(cap: usize) {
    let msg = format!("Content stream exceeded {cap} operators, truncating");
    crate::diagnostics::diag_warn!(count = cap, "content stream exceeded operator cap; truncating");
    crate::diagnostics::warnings::record_warning(crate::diagnostics::warnings::Warning {
        category: crate::diagnostics::warnings::WarningCategory::OperatorCapExceeded,
        page: None,
        message: msg,
        spec_section: Some("Annex C"),
    });
}

/// Parse a content stream into a sequence of operators.
///
/// Content streams use postfix notation where operands precede the operator.
/// For example: `100 200 Td` means "move text position to (100, 200)".
///
/// Includes safety limits: bails out after [`ResourceLimits::max_operators`](crate::ResourceLimits)
/// operators at its default, or `MAX_CONSECUTIVE_ERRORS` consecutive parse failures.
pub fn parse_content_stream(data: &[u8]) -> Result<Vec<Operator>> {
    parse_content_stream_with_limit(data, MAX_OPERATORS)
}

/// [`parse_content_stream`] that keeps at most `max_operators` operators; `0` keeps all of them.
pub fn parse_content_stream_with_limit(data: &[u8], max_operators: usize) -> Result<Vec<Operator>> {
    parse_operators(data, max_operators, None)
}

/// [`parse_content_stream`] under a document's operator cap and interrupt.
pub(crate) fn parse_content_stream_for(data: &[u8], limits: &ResourceLimits) -> Result<Vec<Operator>> {
    parse_operators(data, limits.max_operators, limits.interrupt())
}

pub(crate) fn parse_operators(
    data: &[u8],
    max_operators: usize,
    interrupt: Option<&Interrupt>,
) -> Result<Vec<Operator>> {
    check_interrupt_at(interrupt, 0)?;
    let max_operators = crate::limits::operator_cap(max_operators);
    let estimated_capacity = data.len() / 20;
    let mut operators = Vec::with_capacity(estimated_capacity.min(100_000));
    let mut input = data;
    let mut strings = StringEnds::new(data);
    let mut consecutive_errors: usize = 0;

    while !input.is_empty() {
        if let Ok((rest, _)) = skip_ws(input) {
            input = rest;
        }

        if input.is_empty() {
            break;
        }

        match parse_operator_with_operands(&mut strings, input) {
            Ok((rest, op)) => {
                operators.push(op);
                input = rest;
                consecutive_errors = 0;
                check_interrupt_at(interrupt, operators.len())?;

                if operators.len() >= max_operators {
                    push_operator_cap_warning(max_operators);
                    break;
                }
            }
            Err(_) => {
                consecutive_errors += 1;
                if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                    crate::diagnostics::diag_warn!(
                        count = MAX_CONSECUTIVE_ERRORS,
                        bytes = input.len(),
                        "content stream had too many consecutive parse errors; bailing out"
                    );
                    break;
                }
                // If we can't parse, skip the problematic byte and continue
                // This makes us more resilient to malformed streams ~keep
                if input.len() > 1 {
                    input = &input[strings.resync_len(input)..];
                } else {
                    break;
                }
            }
        }
    }

    Ok(operators)
}

/// Visit a complete content stream without the recovery and truncation used for extraction.
#[doc(hidden)]
pub fn visit_complete_content_stream(
    data: &[u8],
    operator_limit: usize,
    visit: impl FnMut(Operator) -> bool,
) -> Result<bool> {
    let operator_limit = operator_limit.min(MAX_OPERATORS);
    visit_content_stream(data, operator_limit, None, false, visit)
}

/// [`visit_complete_content_stream`] under a document's operator cap and interrupt as well as
/// `operator_limit`.
pub(crate) fn visit_complete_content_stream_with_limit(
    data: &[u8],
    operator_limit: usize,
    limits: &ResourceLimits,
    visit: impl FnMut(Operator) -> bool,
) -> Result<bool> {
    let operator_limit = operator_limit.min(limits.operator_cap());
    visit_content_stream(data, operator_limit, limits.interrupt(), false, visit)
}

pub(crate) fn visit_strict_content_stream(
    data: &[u8],
    operator_limit: usize,
    limits: &ResourceLimits,
    visit: impl FnMut(Operator) -> bool,
) -> Result<bool> {
    let operator_limit = operator_limit.min(limits.operator_cap());
    visit_content_stream(data, operator_limit, limits.interrupt(), true, visit)
}

fn visit_content_stream(
    data: &[u8],
    operator_limit: usize,
    interrupt: Option<&Interrupt>,
    strict: bool,
    mut visit: impl FnMut(Operator) -> bool,
) -> Result<bool> {
    let mut input = data;
    let mut strings = StringEnds::new(data);
    let mut remaining = operator_limit;
    loop {
        check_interrupt_at(interrupt, operator_limit - remaining)?;
        let offset = data.len() - input.len();
        let invalid = || crate::error::Error::ParseError {
            offset,
            reason: "Incomplete content stream audit".to_string(),
        };
        let (rest, _) = skip_ws(input).map_err(|_| invalid())?;
        if rest.is_empty() {
            return Ok(true);
        }
        if remaining == 0 {
            return Err(invalid());
        }
        let (next, op) = parse_operator(&mut strings, rest, strict).map_err(|_| invalid())?;
        if next.len() >= rest.len() {
            return Err(invalid());
        }
        if !visit(op) {
            return Ok(false);
        }
        input = next;
        remaining -= 1;
    }
}

/// Parse a content stream for path extraction, skipping BT/ET text blocks.
///
/// This is a performance-optimized variant of [`parse_content_stream`] that:
/// 1. Skips text object blocks (BT…ET) at the byte level
/// 2. Parses common path/state/color operators at the byte level using fast
///    float parsing — no nom overhead, no Object heap allocation
/// 3. Falls back to full `parse_operator_with_operands` only for complex
///    operators (Do, gs, d, inline images)
///
/// # Performance
///
/// For graphics-heavy pages (e.g., 15 MB of vector paths with 50K cm operators),
/// this is 2–4× faster than the full parser because it avoids allocating
/// `Object::Real` for each numeric operand. Common operators like `m`, `l`, `c`,
/// `re`, `cm`, `rg` are parsed entirely from raw bytes.
pub fn parse_content_stream_paths_only(data: &[u8]) -> Result<Vec<Operator>> {
    parse_content_stream_paths_only_with_limit(data, MAX_OPERATORS)
}

/// [`parse_content_stream_paths_only`] that keeps at most `max_operators` operators; `0` keeps all of them.
pub fn parse_content_stream_paths_only_with_limit(data: &[u8], max_operators: usize) -> Result<Vec<Operator>> {
    let max_operators = crate::limits::operator_cap(max_operators);
    let estimated_capacity = data.len() / 20;
    let mut operators = Vec::with_capacity(estimated_capacity.min(100_000).min(max_operators));
    visit_path_operators(data, max_operators, None, |op| {
        operators.push(op);
        ControlFlow::Continue(())
    });
    Ok(operators)
}

/// How many path operators a Form stream holds when the scan reaches its end within `operator_limit`.
///
/// Counting first lets a Form be checked against the page budget without holding its operators: a
/// figure Form is tens of thousands of them, which [`visit_form_path_operators`] then replays one
/// at a time from the same bytes and limit.
pub(crate) fn count_complete_form_path_operators(data: &[u8], operator_limit: usize) -> Option<usize> {
    let (count, complete) =
        visit_path_operators(
            data,
            operator_limit,
            Some(operator_limit),
            |_| ControlFlow::Continue(()),
        );
    complete.then_some(count)
}

/// Feed `visit` the operators [`count_complete_form_path_operators`] counted for the same bytes and limit.
pub(crate) fn visit_form_path_operators(data: &[u8], operator_limit: usize, mut visit: impl FnMut(Operator)) {
    visit_path_operators(data, operator_limit, Some(operator_limit), |op| {
        visit(op);
        ControlFlow::Continue(())
    });
}

/// Feed `visit` the operators [`parse_content_stream_paths_only`] would collect, one at a time, under
/// the same operator cap, without holding the list. The scan stops at the first `Break`, which is
/// returned.
pub(crate) fn visit_page_path_operators<B>(
    data: &[u8],
    max_operators: usize,
    mut visit: impl FnMut(Operator) -> ControlFlow<B>,
) -> ControlFlow<B> {
    let mut stopped = None;
    let max_operators = crate::limits::operator_cap(max_operators);
    visit_path_operators(data, max_operators, None, |op| match visit(op) {
        ControlFlow::Continue(()) => ControlFlow::Continue(()),
        ControlFlow::Break(value) => {
            stopped = Some(value);
            ControlFlow::Break(())
        }
    });
    stopped.map_or(ControlFlow::Continue(()), ControlFlow::Break)
}

/// Pass each path operator of `data` to `emit` in stream order until `emit` breaks. Returns how
/// many were emitted and whether the scan reached the end of the stream.
fn visit_path_operators(
    data: &[u8],
    max_operators: usize,
    operator_limit: Option<usize>,
    mut emit: impl FnMut(Operator) -> ControlFlow<()>,
) -> (usize, bool) {
    let mut emitted: usize = 0;
    let len = data.len();
    let mut i: usize = 0;
    let mut operand_start: usize = 0;
    let mut consecutive_errors: usize = 0;
    let mut stopped = false;
    let mut strings = StringEnds::new(data);

    loop {
        if stopped {
            return (emitted, false);
        }
        while i < len && BYTE_CLASS[data[i] as usize] == SCAN_SKIP {
            i += 1;
        }
        if i >= len {
            break;
        }
        if operator_limit.is_some() && data[i] == b'%' {
            while i < len && data[i] != b'\n' && data[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if operator_limit.is_none() && emitted >= max_operators {
            push_operator_cap_warning(max_operators);
            return (emitted, false);
        }

        match BYTE_CLASS[data[i] as usize] {
            SCAN_ALPHA => {
                let first_byte = data[i];
                let second_is_non_alpha = i + 1 >= len || BYTE_CLASS[data[i + 1] as usize] != SCAN_ALPHA;

                if second_is_non_alpha && first_byte == b's' && operator_limit.is_some() && max_operators - emitted < 2
                {
                    return (emitted, false);
                }
                if second_is_non_alpha {
                    let operands = &data[operand_start..i];
                    let op = match first_byte {
                        b'S' => Some(Operator::Stroke),
                        b'n' => Some(Operator::EndPath),
                        b'h' => Some(Operator::ClosePath),
                        b'q' => Some(Operator::SaveState),
                        b'Q' => Some(Operator::RestoreState),
                        b'm' => parse_floats::<2>(operands).map(|f| Operator::MoveTo { x: f[0], y: f[1] }),
                        b'l' => parse_floats::<2>(operands).map(|f| Operator::LineTo { x: f[0], y: f[1] }),
                        b'c' => parse_floats::<6>(operands).map(|f| Operator::CurveTo {
                            x1: f[0],
                            y1: f[1],
                            x2: f[2],
                            y2: f[3],
                            x3: f[4],
                            y3: f[5],
                        }),
                        b'v' => parse_floats::<4>(operands).map(|f| Operator::CurveToV {
                            x2: f[0],
                            y2: f[1],
                            x3: f[2],
                            y3: f[3],
                        }),
                        b'y' => parse_floats::<4>(operands).map(|f| Operator::CurveToY {
                            x1: f[0],
                            y1: f[1],
                            x3: f[2],
                            y3: f[3],
                        }),
                        b'w' => parse_floats::<1>(operands).map(|f| Operator::SetLineWidth { width: f[0] }),
                        b'J' => parse_floats::<1>(operands).map(|f| Operator::SetLineCap { cap_style: f[0] as u8 }),
                        b'j' => parse_floats::<1>(operands).map(|f| Operator::SetLineJoin { join_style: f[0] as u8 }),
                        b'M' => parse_floats::<1>(operands).map(|f| Operator::SetMiterLimit { limit: f[0] }),
                        b'g' => parse_floats::<1>(operands).map(|f| Operator::SetFillGray { gray: f[0] }),
                        b'G' => parse_floats::<1>(operands).map(|f| Operator::SetStrokeGray { gray: f[0] }),
                        b'f' | b'F' => Some(Operator::Fill),
                        b'B' => Some(Operator::FillStroke),
                        b'b' => Some(Operator::CloseFillStroke),
                        // s = close path + stroke. This byte-level fast path emits the
                        // decomposed ClosePath + Stroke pair; the object parser emits the
                        // single Operator::CloseStroke variant instead. The split is
                        // deliberate -- consumers handle both, and PathExtractor's
                        // close_and_stroke() is exactly close_path() + stroke() -- but it
                        // means a CloseStroke arm is unreachable from THIS parser. Do not
                        // "tidy" those arms away. See GH#1633 and the matching note in
                        // rendering/page_renderer.rs. ~keep
                        b's' => {
                            emitted += 1;
                            stopped = stopped || emit(Operator::ClosePath).is_break();
                            Some(Operator::Stroke)
                        }
                        b'W' => Some(Operator::ClipNonZero),
                        b'i' => {
                            operand_start = i + 1;
                            i += 1;
                            consecutive_errors = 0;
                            continue;
                        }
                        _ => None,
                    };
                    if op.is_some() && emitted >= max_operators {
                        return (emitted, false);
                    }
                    if let Some(op) = op {
                        emitted += 1;
                        stopped = stopped || emit(op).is_break();
                        i += 1;
                        operand_start = i;
                        consecutive_errors = 0;
                        continue;
                    }
                }

                let op_start = i;
                while i < len
                    && (data[i].is_ascii_alphanumeric() || data[i] == b'\'' || data[i] == b'"' || data[i] == b'*')
                {
                    i += 1;
                }
                let op = &data[op_start..i];

                if op == b"true" || op == b"false" || op == b"null" {
                    consecutive_errors = 0;
                    continue;
                }

                consecutive_errors = 0;
                let operands = &data[operand_start..op_start];

                if op == b"BT" {
                    match scan_to_et(&mut strings, i) {
                        Some(rest) => {
                            i = len - rest.len();
                            operand_start = i;
                        }
                        None => return (emitted, false),
                    }
                    continue;
                }

                let fast_op = match op {
                    b"cm" => parse_six_floats(operands).map(|(a, b, c, d, e, f)| Operator::Cm { a, b, c, d, e, f }),
                    b"re" => parse_floats::<4>(operands).map(|f| Operator::Rectangle {
                        x: f[0],
                        y: f[1],
                        width: f[2],
                        height: f[3],
                    }),
                    b"rg" => parse_floats::<3>(operands).map(|f| Operator::SetFillRgb {
                        r: f[0],
                        g: f[1],
                        b: f[2],
                    }),
                    b"RG" => parse_floats::<3>(operands).map(|f| Operator::SetStrokeRgb {
                        r: f[0],
                        g: f[1],
                        b: f[2],
                    }),
                    b"k" => parse_floats::<4>(operands).map(|f| Operator::SetFillCmyk {
                        c: f[0],
                        m: f[1],
                        y: f[2],
                        k: f[3],
                    }),
                    b"K" => parse_floats::<4>(operands).map(|f| Operator::SetStrokeCmyk {
                        c: f[0],
                        m: f[1],
                        y: f[2],
                        k: f[3],
                    }),
                    b"f*" => Some(Operator::FillEvenOdd),
                    b"B*" => Some(Operator::FillStrokeEvenOdd),
                    b"b*" => Some(Operator::CloseFillStrokeEvenOdd),
                    b"W*" => Some(Operator::ClipEvenOdd),
                    // Skip text/color-space/shading operators that don't affect paths ~keep
                    b"ET" | b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Tf" | b"Tr" | b"Ts" | b"Td" | b"TD" | b"Tm" | b"Tj"
                    | b"TJ" | b"T*" | b"cs" | b"CS" | b"sc" | b"SC" | b"scn" | b"SCN" | b"ri" | b"sh" | b"EI" => {
                        operand_start = i;
                        continue;
                    }
                    _ => None,
                };

                if emitted >= max_operators {
                    return (emitted, false);
                }
                if let Some(op) = fast_op {
                    emitted += 1;
                    stopped = stopped || emit(op).is_break();
                    operand_start = i;
                    continue;
                }

                match parse_operator_with_operands(&mut strings, &data[operand_start..]) {
                    Ok((rest, op)) => {
                        emitted += 1;
                        stopped = stopped || emit(op).is_break();
                        i = len - rest.len();
                        operand_start = i;
                    }
                    Err(_) => {
                        operand_start = i;
                    }
                }
            }

            SCAN_PAREN => {
                skip_scanned_object(strings.end(i), &mut i, &mut operand_start, &mut consecutive_errors);
            }
            SCAN_ANGLE => {
                if i + 1 < len && data[i + 1] == b'<' {
                    // Dictionary — skip (shouldn't appear in content streams) ~keep
                    i += 2;
                } else {
                    match strings.raw_hex_string_end(i) {
                        Some(end) => {
                            i = end;
                            consecutive_errors = 0;
                        }
                        None => {
                            i += 1;
                            consecutive_errors += 1;
                        }
                    }
                }
            }
            SCAN_BRACKET => match skip_bracket_array_scan(&mut strings, i) {
                StringEnd::Closed(end) => i = end,
                StringEnd::Recovered(end) => {
                    // The operands before an array that a recovered string ends belong to no operator. ~keep
                    i = end;
                    operand_start = end;
                }
                StringEnd::Unclosed => i = len,
            },
            SCAN_SLASH => {
                i = skip_name_raw(data, i);
            }
            SCAN_PERCENT => {
                while i < len && data[i] != b'\n' && data[i] != b'\r' {
                    i += 1;
                }
            }
            _ => {
                i += 1;
                consecutive_errors += 1;
                if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                    crate::diagnostics::diag_warn!(
                        count = MAX_CONSECUTIVE_ERRORS,
                        bytes = len - i,
                        "content stream had too many consecutive parse errors; bailing out"
                    );
                    return (emitted, false);
                }
            }
        }
    }

    (emitted, true)
}

/// Skips a `[...]`-delimited array in the paths-only fast scanner, honoring
/// nested arrays and literal-string parens so a `)` or `]` inside a string
/// doesn't terminate the array early. Pure code motion out of the
/// `SCAN_BRACKET` arm of `parse_content_stream_paths_only`. Ends as
/// [`array_end`] does. ~keep
fn skip_bracket_array_scan(strings: &mut StringEnds<'_>, start: usize) -> StringEnd {
    let data = strings.data();
    let len = data.len();
    let mut i = start + 1;
    let mut depth = 1u32;
    while i < len && depth > 0 {
        match data[i] {
            b'[' => depth += 1,
            b']' => depth -= 1,
            b'%' => {
                i = skip_comment(data, i);
                continue;
            }
            b'(' => match strings.end(i) {
                StringEnd::Closed(end) => {
                    i = end;
                    continue;
                }
                StringEnd::Recovered(end) => return StringEnd::Recovered(end),
                StringEnd::Unclosed => {}
            },
            _ => {}
        }
        i += 1;
    }
    if depth == 0 {
        StringEnd::Closed(i)
    } else {
        StringEnd::Unclosed
    }
}

/// Test-only reference parser for the byte-level graphics-region scanner.
///
/// It is not equivalent to `parse_and_execute_text_only`, which reconstructs the graphics state
/// around >256KB text regions by a different route, so extraction never calls it. The tests below
/// pin the scanner's operand skipping and error recovery through it.
#[cfg(test)]
pub fn parse_content_stream_text_only(data: &[u8]) -> Result<Vec<Operator>> {
    let estimated_capacity = data.len() / 40;
    let mut operators = Vec::with_capacity(estimated_capacity.min(50_000));
    let mut input = data;
    let mut strings = StringEnds::new(data);
    let mut consecutive_errors: usize = 0;
    let mut inside_text = false;

    while !input.is_empty() {
        if let Ok((rest, _)) = multispace0::<&[u8], nom::error::Error<&[u8]>>.parse(input) {
            input = rest;
        }
        if input.is_empty() {
            break;
        }

        if operators.len() >= MAX_OPERATORS {
            push_operator_cap_warning(MAX_OPERATORS);
            break;
        }

        if inside_text {
            match parse_operator_with_operands(&mut strings, input) {
                Ok((rest, op)) => {
                    if matches!(op, Operator::EndText) {
                        inside_text = false;
                    }
                    operators.push(op);
                    input = rest;
                    consecutive_errors = 0;
                }
                Err(_) => {
                    consecutive_errors += 1;
                    if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                        crate::diagnostics::diag_warn!(
                            count = MAX_CONSECUTIVE_ERRORS,
                            bytes = input.len(),
                            "content stream had too many consecutive parse errors; bailing out"
                        );
                        break;
                    }
                    if input.len() > 1 {
                        input = &input[strings.resync_len(input)..];
                    } else {
                        break;
                    }
                }
            }
        } else {
            // Outside BT/ET: byte-level scan — skip operands and graphics
            // operators using raw index arithmetic (no nom IResult overhead). ~keep
            let should_continue = handle_graphics_region_step_buffered(
                &mut strings,
                &mut input,
                &mut consecutive_errors,
                &mut operators,
                &mut inside_text,
            );
            if !should_continue {
                break;
            }
        }
    }

    Ok(operators)
}

/// Handles one iteration of `parse_content_stream_text_only`'s outer loop
/// while outside a `BT`/`ET` text block: dispatches on `scan_graphics_region`
/// and pushes any operator it should emit into `operators`. Returns `false`
/// when the caller's loop should stop (end of data or too many consecutive
/// errors). Pure code motion out of the function's `else` branch. ~keep
#[cfg(test)]
fn handle_graphics_region_step_buffered(
    strings: &mut StringEnds,
    input: &mut &[u8],
    consecutive_errors: &mut usize,
    operators: &mut Vec<Operator>,
    inside_text: &mut bool,
) -> bool {
    match scan_graphics_region(strings, input, consecutive_errors) {
        ScanResult::EndOfData => false,
        ScanResult::FoundBT { rest } => {
            operators.push(Operator::BeginText);
            *input = rest;
            *inside_text = true;
            true
        }
        ScanResult::InlineImage { rest } => {
            match parse_inline_image(strings, rest) {
                Ok((rest2, _)) => *input = rest2,
                Err(_) => *input = rest,
            }
            true
        }
        ScanResult::NeedFullParse {
            operand_start,
            after_op,
        } => {
            match parse_operator_with_operands(strings, operand_start) {
                Ok((rest2, op)) => {
                    operators.push(op);
                    *input = rest2;
                }
                Err(_) => *input = after_op,
            }
            true
        }
        ScanResult::DeferredThenText {
            deferred_start,
            trigger_start,
        } => {
            // Re-parse the deferred q/cm/Q region to emit CTM-affecting ops.
            // The trigger (BT/BI/Do/etc.) is NOT included — the next iteration
            // of the outer loop re-enters scan_graphics_region which returns
            // the trigger via FoundBT / InlineImage / NeedFullParse. ~keep
            replay_deferred_operators(strings, deferred_start, trigger_start, operators);
            *input = trigger_start;
            *consecutive_errors = 0;
            true
        }
        ScanResult::SimpleOp { op, rest } => {
            operators.push(op);
            *input = rest;
            true
        }
        ScanResult::TooManyErrors { remaining } => {
            crate::diagnostics::diag_warn!(
                count = MAX_CONSECUTIVE_ERRORS,
                bytes = remaining.len(),
                "content stream had too many consecutive parse errors; bailing out"
            );
            false
        }
    }
}

/// Replays operators from `deferred_start` up to (but not including)
/// `trigger_start`, pushing each into `operators`. Used when the
/// graphics-region scanner defers CTM-affecting operators (q/cm/Q) ahead of a
/// BT/BI/Do trigger it hasn't consumed yet. Pure code motion out of the
/// `DeferredThenText` handling shared by the vec-building content-stream
/// parsers. ~keep
fn replay_deferred_operators(
    strings: &mut StringEnds,
    deferred_start: &[u8],
    trigger_start: &[u8],
    operators: &mut Vec<Operator>,
) {
    let mut remaining = deferred_start;
    while remaining.len() > trigger_start.len() {
        match parse_operator_with_operands(strings, remaining) {
            Ok((rest2, op)) => {
                operators.push(op);
                remaining = rest2;
            }
            Err(_) => {
                if remaining.len() > 1 {
                    remaining = &remaining[strings.resync_len(remaining)..];
                } else {
                    break;
                }
            }
        }
    }
}

/// Text-state parameters tracked by [`forward_scan_ctm`].
///
/// These persist across `BT`/`ET` (ISO 32000-1 §9.3 — `BT` resets only the
/// text and line matrices, §9.4.1) and are saved/restored by `q`/`Q`, so a
/// BT block may rely on a value set by an earlier block or between blocks.
/// The prescan path parses each region in isolation inside a synthesized
/// SaveState/RestoreState wrap, which would silently reset them; the scan
/// tracks them so the region wrapper can re-inject the inherited values.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PrescanTextState {
    /// Character spacing (`Tc`).
    char_spacing: f32,
    /// Word spacing (`Tw`).
    word_spacing: f32,
    /// Horizontal scaling percentage (`Tz`).
    horiz_scaling: f32,
    /// Text leading (`TL`, and `TD`'s implicit `TL = -ty`).
    leading: f32,
    /// Text rise (`Ts`).
    rise: f32,
    /// Text rendering mode (`Tr`).
    render_mode: u8,
}

impl Default for PrescanTextState {
    fn default() -> Self {
        PrescanTextState {
            char_spacing: 0.0,
            word_spacing: 0.0,
            horiz_scaling: 100.0,
            leading: 0.0,
            rise: 0.0,
            render_mode: 0,
        }
    }
}

/// Graphics state saved by `q` and restored by `Q` during the prescan.
struct PrescanSavedState {
    ctm: Matrix,
    font_index: Option<usize>,
    text: PrescanTextState,
    fill_space: Option<String>,
    fill_op: Option<Operator>,
}

/// Graphics state snapshot captured at a text position by [`forward_scan_ctm`].
#[derive(Debug)]
struct PrescanState {
    /// Accumulated CTM components (a, b, c, d, e, f).
    ctm: (f32, f32, f32, f32, f32, f32),
    /// The most recent operator that selected the font, if any.
    font: Option<ScanFont>,
    /// Persistent text-state parameters at this position.
    text: PrescanTextState,
    /// Fill color space set by `cs`, if any. Replayed before `fill_op` so the
    /// components are interpreted in the right space.
    fill_space: Option<String>,
    /// Most recent fill-color operator (`rg`/`g`/`k`/`sc`/`scn`), if any.
    /// Glyph color comes from the fill state, so losing this across region
    /// boundaries turns colored text black (`chars_hash`-only sweep diffs).
    fill_op: Option<Operator>,
}

/// How [`forward_scan_ctm`] saw the font selected, replayed before a region.
#[derive(Debug, Clone)]
enum ScanFont {
    /// `Tf`: font name and size.
    Tf(String, f32),
    /// A `gs` whose ExtGState has a usable `/Font`.
    ExtGState(String),
}

impl ScanFont {
    fn operator(&self) -> Operator {
        match self {
            ScanFont::Tf(font, size) => Operator::Tf {
                font: font.clone(),
                size: *size,
            },
            ScanFont::ExtGState(dict_name) => Operator::SetExtGState {
                dict_name: dict_name.clone(),
            },
        }
    }
}

/// Lightweight forward scan that tracks graphics state across the full content stream.
///
/// Scans the stream recognizing only `q`, `Q`, `cm`, `Tf`, `gs`, the persistent
/// text-state operators (`Tc`, `Tw`, `Tz`, `TL`, `Ts`, `Tr`, plus `TD`'s
/// implicit leading and `"`'s implicit `Tw`/`Tc`), and the fill-color
/// operators (`rg`, `g`, `k`, `cs`, `sc`, `scn`), skipping all path and
/// text-showing operators.
/// Records the accumulated CTM, font, and text state at each position in
/// `text_positions`.
///
/// This is much cheaper than full parsing. Numeric operands are tracked in a
/// rolling buffer so `cm` operands are always available when the operator is
/// encountered.
///
/// # Arguments
///
/// * `data` - Raw content stream bytes
/// * `text_positions` - Byte offsets of BT/Do operators to record state at
/// * `gs_selects_font` - Whether `gs` with the named ExtGState selects a font
///
/// # Returns
///
/// One [`PrescanState`] per entry in `text_positions` (same order).
/// Returns `None` if the scan encounters unrecoverable problems.
fn forward_scan_ctm(
    data: &[u8],
    text_positions: &[usize],
    gs_selects_font: &mut dyn FnMut(&str) -> bool,
) -> Option<Vec<PrescanState>> {
    if text_positions.is_empty() {
        return Some(Vec::new());
    }

    // Font tracking: store the selections in a table, reference by index
    // in ctm_stack to avoid String cloning on every q/Q. ~keep
    let mut strings = StringEnds::new(data);
    let mut font_table: Vec<ScanFont> = Vec::new();
    let mut current_font_idx: Option<usize> = None;
    let mut ctm_stack = Vec::with_capacity(32);
    let mut ctm = Matrix::identity();
    let mut text_state = PrescanTextState::default();
    let mut fill_space: Option<String> = None;
    let mut fill_op: Option<Operator> = None;

    // Rolling buffer of recent numeric operands (for cm's 6 floats) ~keep
    let mut num_buf: [f32; 6] = [0.0; 6];
    let mut num_count: usize = 0;

    let mut last_name: Option<String> = None;

    let mut sorted_positions: Vec<(usize, usize)> = text_positions.iter().copied().enumerate().collect();
    sorted_positions.sort_by_key(|&(_, pos)| pos);
    let mut next_tp_idx = 0;

    let mut results: Vec<PrescanState> = (0..text_positions.len())
        .map(|_| PrescanState {
            ctm: (0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
            font: None,
            text: PrescanTextState::default(),
            fill_space: None,
            fill_op: None,
        })
        .collect();

    let len = data.len();
    let mut i = 0;

    while i < len {
        while next_tp_idx < sorted_positions.len() && sorted_positions[next_tp_idx].1 <= i {
            let (orig_idx, _) = sorted_positions[next_tp_idx];
            results[orig_idx] = PrescanState {
                ctm: (ctm.a, ctm.b, ctm.c, ctm.d, ctm.e, ctm.f),
                font: current_font_idx.map(|idx| font_table[idx].clone()),
                text: text_state,
                fill_space: fill_space.clone(),
                fill_op: fill_op.clone(),
            };
            next_tp_idx += 1;
        }

        if next_tp_idx >= sorted_positions.len() {
            break;
        }

        let b = data[i];

        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        if b.is_ascii_digit() || b == b'-' || b == b'+' || (b == b'.' && i + 1 < len && data[i + 1].is_ascii_digit()) {
            let start = i;
            i += 1;
            while i < len && (data[i].is_ascii_digit() || data[i] == b'.') {
                i += 1;
            }
            if let Some(val) = parse_number_bytes(&data[start..i]) {
                if num_count < 6 {
                    num_buf[num_count] = val;
                    num_count += 1;
                } else {
                    num_buf.rotate_left(1);
                    num_buf[5] = val;
                }
            }
            continue;
        }

        if b.is_ascii_alphabetic() {
            let op_start = i;
            i += 1;
            while i < len && (data[i].is_ascii_alphabetic() || data[i] == b'*' || data[i] == b'\'' || data[i] == b'"') {
                i += 1;
            }
            let op = &data[op_start..i];

            match op {
                b"BI" => {
                    // Inline image (§8.9.7): `BI key/val pairs ID
                    // <binary data> EI`. The binary image bytes can
                    // contain stray q/Q/cm-shaped ASCII sequences
                    // that would corrupt the CTM stack if parsed as
                    // operators. Skip the whole block by scanning
                    // to the first whitespace-bounded `EI` (`EI`
                    // embedded inside the binary data is tolerated
                    // because the surrounding bytes are unlikely to
                    // be whitespace). ~keep
                    num_count = 0;
                    i = skip_inline_image_scan(&mut strings, data, i);
                    continue;
                }
                b"q" => {
                    ctm_stack.push(PrescanSavedState {
                        ctm,
                        font_index: current_font_idx,
                        text: text_state,
                        fill_space: fill_space.clone(),
                        fill_op: fill_op.clone(),
                    });
                    num_count = 0;
                }
                b"Q" => {
                    if let Some(saved) = ctm_stack.pop() {
                        ctm = saved.ctm;
                        current_font_idx = saved.font_index;
                        text_state = saved.text;
                        fill_space = saved.fill_space;
                        fill_op = saved.fill_op;
                    }
                    num_count = 0;
                }
                b"cm" => {
                    if num_count >= 6 {
                        let base = num_count - 6;
                        let new_ctm = Matrix {
                            a: num_buf[base],
                            b: num_buf[base + 1],
                            c: num_buf[base + 2],
                            d: num_buf[base + 3],
                            e: num_buf[base + 4],
                            f: num_buf[base + 5],
                        };
                        ctm = new_ctm.multiply(&ctm);
                    }
                    num_count = 0;
                }
                b"Tf" => {
                    record_scan_font(&num_buf, num_count, &last_name, &mut font_table, &mut current_font_idx);
                    num_count = 0;
                }
                b"gs" => {
                    if let Some(name) = &last_name
                        && gs_selects_font(name)
                    {
                        current_font_idx = Some(font_table.len());
                        font_table.push(ScanFont::ExtGState(name.clone()));
                    }
                    num_count = 0;
                }
                b"Tc" => {
                    apply_scan_text_state_f32(&num_buf, num_count, &mut text_state.char_spacing);
                    num_count = 0;
                }
                b"Tw" => {
                    apply_scan_text_state_f32(&num_buf, num_count, &mut text_state.word_spacing);
                    num_count = 0;
                }
                b"Tz" => {
                    apply_scan_text_state_f32(&num_buf, num_count, &mut text_state.horiz_scaling);
                    num_count = 0;
                }
                b"TL" => {
                    apply_scan_text_state_f32(&num_buf, num_count, &mut text_state.leading);
                    num_count = 0;
                }
                b"Ts" => {
                    apply_scan_text_state_f32(&num_buf, num_count, &mut text_state.rise);
                    num_count = 0;
                }
                b"Tr" => {
                    apply_scan_render_mode(&num_buf, num_count, &mut text_state.render_mode);
                    num_count = 0;
                }
                b"TD" => {
                    // `tx ty TD` also sets the leading to -ty (§9.4.2). ~keep
                    apply_scan_leading_from_td(&num_buf, num_count, &mut text_state.leading);
                    num_count = 0;
                }
                b"rg" => {
                    apply_scan_fill_rgb(&num_buf, num_count, &mut fill_op, &mut fill_space);
                    num_count = 0;
                }
                b"g" => {
                    apply_scan_fill_gray(&num_buf, num_count, &mut fill_op, &mut fill_space);
                    num_count = 0;
                }
                b"k" => {
                    apply_scan_fill_cmyk(&num_buf, num_count, &mut fill_op, &mut fill_space);
                    num_count = 0;
                }
                b"cs" => {
                    // `cs` resets the fill color to the space's initial value,
                    // so any earlier color operator no longer applies. ~keep
                    apply_scan_fill_colorspace(&mut last_name, &mut fill_space, &mut fill_op);
                    num_count = 0;
                }
                b"sc" => {
                    // Operands are the TAIL of the rolling buffer, like every
                    // other arm. The buffer holds 6, so at 7+ operands the
                    // leading ones have rotated away and a full count no
                    // longer proves a complete window; replay only the 1-4
                    // component device-sized spaces rather than a truncated,
                    // plausible-looking wrong color. ~keep
                    apply_scan_fill_sc(&num_buf, num_count, &mut fill_op);
                    num_count = 0;
                }
                b"scn" => {
                    apply_scan_fill_scn(&num_buf, num_count, &mut last_name, &mut fill_op);
                    num_count = 0;
                }
                _ => {
                    num_count = 0;
                }
            }
            // A name operand belongs to the operator that follows it; once any
            // operator has executed, a surviving `last_name` is stale. Without
            // this, `/GS0 gs 0.5 scn` fabricated a pattern named GS0. ~keep
            last_name = None;
            continue;
        }

        // `'` and `"` are the only operators that don't start with an
        // alphabetic byte. `aw ac string "` also persistently sets the word
        // and character spacing, like `Tw`/`Tc` (§9.4.3); the operands
        // survive the string skip because strings don't reset the buffer. ~keep
        if b == b'"' || b == b'\'' {
            if b == b'"' && num_count >= 2 {
                text_state.word_spacing = num_buf[num_count - 2];
                text_state.char_spacing = num_buf[num_count - 1];
            }
            num_count = 0;
            last_name = None;
            i += 1;
            continue;
        }

        // Skip string literals to avoid false matches. Numeric operands are
        // kept after a closed string: they may belong to a following `"`, and
        // any other operator resets the buffer itself. A string that never
        // closes ends at a stop line, so the operands before it belong to no
        // operator. ~keep
        if b == b'(' {
            i = match strings.end(i) {
                StringEnd::Closed(end) => end,
                StringEnd::Recovered(end) => {
                    num_count = 0;
                    last_name = None;
                    end
                }
                StringEnd::Unclosed => len,
            };
            continue;
        }
        // A dictionary or hex string that never closes ends at a stop line like a string does, and the operands
        // before it belong to no operator. A closed dictionary resets the operands; a closed hex string keeps
        // them. ~keep
        if b == b'<' {
            let is_dict = data.get(i + 1) == Some(&b'<');
            let end = if is_dict {
                strings.dict_end_as(i, BaseRead::ToClose)
            } else {
                strings.hex_string_end(i)
            };
            i = match end {
                StringEnd::Closed(end) => {
                    if is_dict {
                        num_count = 0;
                    }
                    end
                }
                StringEnd::Recovered(end) => {
                    num_count = 0;
                    last_name = None;
                    end
                }
                StringEnd::Unclosed => len,
            };
            continue;
        }

        if b == b'/' {
            let name_start = i + 1;
            i += 1;
            while i < len && !is_whitespace_or_delimiter(data[i]) {
                i += 1;
            }
            last_name = Some(crate::lexer::decode_name_escapes(&data[name_start..i]));
            num_count = 0;
            continue;
        }
        if b == b'%' {
            while i < len && data[i] != b'\n' && data[i] != b'\r' {
                i += 1;
            }
            continue;
        }

        i += 1;
    }

    while next_tp_idx < sorted_positions.len() {
        let (orig_idx, _) = sorted_positions[next_tp_idx];
        results[orig_idx] = PrescanState {
            ctm: (ctm.a, ctm.b, ctm.c, ctm.d, ctm.e, ctm.f),
            font: current_font_idx.map(|idx| font_table[idx].clone()),
            text: text_state,
            fill_space: fill_space.clone(),
            fill_op: fill_op.clone(),
        };
        next_tp_idx += 1;
    }

    Some(results)
}

/// Skips an inline image (`BI ... ID <bytes> EI`) during the forward CTM scan, ending where
/// [`inline_image_extent`] does. When its dictionary does not parse, scans for an `EI` bounded by
/// whitespace/delimiter bytes. ~keep
fn skip_inline_image_scan(strings: &mut StringEnds<'_>, data: &[u8], start: usize) -> usize {
    let len = data.len();
    if let Ok((rest, _)) = inline_image_extent(strings, &data[start..]) {
        return len - rest.len();
    }
    let mut j = start;
    while j + 1 < len {
        if data[j] == b'E' && data[j + 1] == b'I' {
            let before_ok = j == 0 || data[j - 1].is_ascii_whitespace();
            let after_ok = j + 2 >= len
                || data[j + 2].is_ascii_whitespace()
                || matches!(data[j + 2], b'(' | b'<' | b'[' | b'/' | b'%');
            if before_ok && after_ok {
                return j + 2;
            }
        }
        j += 1;
    }
    len
}

/// Handles the `Tf` operator during the forward CTM scan: pushes the
/// resolved (font name, size) pair into `font_table` and records its index,
/// if both a font name and a size operand are available. Pure code motion
/// out of forward_scan_ctm's `Tf` match arm. ~keep
fn record_scan_font(
    num_buf: &[f32; 6],
    num_count: usize,
    last_name: &Option<String>,
    font_table: &mut Vec<ScanFont>,
    current_font_idx: &mut Option<usize>,
) {
    if num_count < 1 {
        return;
    }
    let size = num_buf[num_count - 1];
    let Some(name) = last_name else {
        return;
    };
    let idx = font_table.len();
    font_table.push(ScanFont::Tf(name.clone(), size));
    *current_font_idx = Some(idx);
}

/// Sets a persistent text-state field from the last pending numeric operand,
/// mirroring the `if num_count >= 1 { field = num_buf[num_count - 1]; }`
/// shape shared by `Tc`, `Tw`, `Tz`, `TL`, and `Ts` in the forward CTM scan.
/// Pure code motion, generalized over which field is written. ~keep
fn apply_scan_text_state_f32(num_buf: &[f32; 6], num_count: usize, field: &mut f32) {
    if num_count >= 1 {
        *field = num_buf[num_count - 1];
    }
}

/// Handles the `Tr` operator during the forward CTM scan. Pure code motion. ~keep
fn apply_scan_render_mode(num_buf: &[f32; 6], num_count: usize, render_mode: &mut u8) {
    if num_count >= 1 {
        *render_mode = num_buf[num_count - 1] as u8;
    }
}

/// Handles the `TD` operator during the forward CTM scan: `tx ty TD` also
/// sets the leading to `-ty` (ISO 32000-1 §9.4.2). Pure code motion. ~keep
fn apply_scan_leading_from_td(num_buf: &[f32; 6], num_count: usize, leading: &mut f32) {
    if num_count >= 2 {
        *leading = -num_buf[num_count - 1];
    }
}

/// Handles the `rg` operator during the forward CTM scan. Pure code motion. ~keep
fn apply_scan_fill_rgb(
    num_buf: &[f32; 6],
    num_count: usize,
    fill_op: &mut Option<Operator>,
    fill_space: &mut Option<String>,
) {
    if num_count >= 3 {
        *fill_op = Some(Operator::SetFillRgb {
            r: num_buf[num_count - 3],
            g: num_buf[num_count - 2],
            b: num_buf[num_count - 1],
        });
    }
    *fill_space = None;
}

/// Handles the `g` operator during the forward CTM scan. Pure code motion. ~keep
fn apply_scan_fill_gray(
    num_buf: &[f32; 6],
    num_count: usize,
    fill_op: &mut Option<Operator>,
    fill_space: &mut Option<String>,
) {
    if num_count >= 1 {
        *fill_op = Some(Operator::SetFillGray {
            gray: num_buf[num_count - 1],
        });
    }
    *fill_space = None;
}

/// Handles the `k` operator during the forward CTM scan. Pure code motion. ~keep
fn apply_scan_fill_cmyk(
    num_buf: &[f32; 6],
    num_count: usize,
    fill_op: &mut Option<Operator>,
    fill_space: &mut Option<String>,
) {
    if num_count >= 4 {
        *fill_op = Some(Operator::SetFillCmyk {
            c: num_buf[num_count - 4],
            m: num_buf[num_count - 3],
            y: num_buf[num_count - 2],
            k: num_buf[num_count - 1],
        });
    }
    *fill_space = None;
}

/// Handles the `cs` operator during the forward CTM scan. `cs` resets the
/// fill color to the space's initial value, so any earlier color operator no
/// longer applies. Pure code motion. ~keep
fn apply_scan_fill_colorspace(
    last_name: &mut Option<String>,
    fill_space: &mut Option<String>,
    fill_op: &mut Option<Operator>,
) {
    if let Some(name) = last_name.take() {
        *fill_space = Some(name);
        *fill_op = None;
    }
}

/// Handles the `sc` operator during the forward CTM scan. Operands are the
/// TAIL of the rolling buffer, like every other arm. The buffer holds 6, so
/// at 7+ operands the leading ones have rotated away and a full count no
/// longer proves a complete window; replay only the 1-4 component
/// device-sized spaces rather than a truncated, plausible-looking wrong
/// color. Pure code motion. ~keep
fn apply_scan_fill_sc(num_buf: &[f32; 6], num_count: usize, fill_op: &mut Option<Operator>) {
    if (1..=4).contains(&num_count) {
        *fill_op = Some(Operator::SetFillColor {
            components: num_buf[..num_count].to_vec(),
        });
    }
}

/// Handles the `scn` operator during the forward CTM scan. Pure code motion. ~keep
fn apply_scan_fill_scn(
    num_buf: &[f32; 6],
    num_count: usize,
    last_name: &mut Option<String>,
    fill_op: &mut Option<Operator>,
) {
    if (1..=4).contains(&num_count) || (num_count == 0 && last_name.is_some()) {
        *fill_op = Some(Operator::SetFillColorN {
            components: num_buf[..num_count].to_vec(),
            name: last_name.take().map(Box::new),
        });
    }
}

/// Result of pre-scanning a content stream for text regions.
#[derive(Debug)]
enum PrescanResult {
    /// No text operators in the stream.
    Empty,
    /// Text regions found with complete CTM context from backward scan alone.
    Regions(Vec<(usize, usize)>),
    /// Text regions found by the backward scan, with a font selected outside them. Each region
    /// keeps its bounds, and so its marked-content scope, and is preceded by the font in force
    /// at its start.
    RegionsWithFonts {
        regions: Vec<(usize, usize)>,
        /// One entry per region, in the same order as `regions`.
        fonts: Vec<Option<ScanFont>>,
    },
    /// Text regions with graphics state from a forward CTM scan.
    ///
    /// Used when the backward scan hit the 4KB limit for at least one BT,
    /// meaning outer CTM context may be missing. Each region is paired with
    /// the full graphics state at its BT/Do position.
    RegionsWithCtm {
        regions: Vec<(usize, usize)>,
        /// One entry per region, in the same order as `regions`.
        region_states: Vec<PrescanState>,
    },
}

impl PrescanResult {
    /// Get the regions from any variant (for testing).
    #[cfg(test)]
    fn regions(&self) -> &[(usize, usize)] {
        match self {
            PrescanResult::Empty => &[],
            PrescanResult::Regions(r) => r,
            PrescanResult::RegionsWithFonts { regions, .. } => regions,
            PrescanResult::RegionsWithCtm { regions, .. } => regions,
        }
    }
}

/// SIMD-accelerated pre-scan to identify text-bearing regions in a content stream.
///
/// Finds BT/Do operators via memchr, then for each one determines the region
/// boundaries and required graphics state. When the backward scan can capture
/// all enclosing `q`/`cm` context within 4KB, returns [`PrescanResult::Regions`].
/// Otherwise, runs a lightweight forward CTM scan to capture the full graphics
/// state and returns [`PrescanResult::RegionsWithCtm`].
///
/// # Arguments
///
/// * `data` - Raw content stream bytes
///
/// # Returns
///
/// Returns `None` if the forward scan fails, signaling the caller to fall back
/// to full stream parsing.
fn prescan_text_regions(
    data: &[u8],
    max_operators: usize,
    gs_selects_font: &mut dyn FnMut(&str) -> bool,
) -> Option<PrescanResult> {
    let len = data.len();
    let mut text_positions: Vec<usize> = Vec::new();
    let mut offset = 0;
    let mut font_states: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    let mut gs_selects_font = |name: &str| {
        *font_states
            .entry(name.to_owned())
            .or_insert_with(|| gs_selects_font(name))
    };

    loop {
        match memchr::memchr2(b'B', b'D', &data[offset..]) {
            None => break,
            Some(rel_pos) => {
                let pos = offset + rel_pos;
                offset = pos + 1;

                let is_match = match data[pos] {
                    b'B' => is_bounded_two_byte_operator(data, pos, b'T'),
                    b'D' => {
                        is_bounded_two_byte_operator(data, pos, b'o')
                            && !matches!(lex_do_context(data, pos), DoContext::InComment | DoContext::InName)
                    }
                    _ => false,
                };
                if is_match {
                    // The full parse that `None` selects stops at the operator cap; a region per operator does not. ~keep
                    if text_positions.len() >= max_operators {
                        return None;
                    }
                    text_positions.push(pos);
                }
            }
        }
    }

    if text_positions.is_empty() {
        return Some(PrescanResult::Empty);
    }

    // `Do` dominating `BT` means chart/figure graphics whose regions would
    // merge across the whole stream. Give up and let the caller parse in full:
    // dropping the `Do` positions would lose every Form XObject's text, which
    // is where CAD sheets keep their schedules, notes and title block. ~keep
    let bt_count = text_positions
        .iter()
        .filter(|&&p| p + 1 < len && data[p] == b'B')
        .count();
    let do_count = text_positions.len() - bt_count;
    if do_count > 50 && do_count > bt_count * 10 {
        return None;
    }

    let mut regions: Vec<(usize, usize)> = Vec::new();
    let mut needs_forward_ctm = false;
    let mut et_search = EtSearch::default();

    for &tp in &text_positions {
        let (mut region_start, hit_limit) = find_region_start(data, tp);
        if data[tp] == b'D' {
            region_start = region_start.min(do_operand_start(data, tp));
        }

        if hit_limit {
            needs_forward_ctm = true;
        }

        let region_end = if data[tp] == b'B' {
            et_search.find(data, tp + 2).unwrap_or(len)
        } else {
            tp + 2
        };

        let end = region_end.min(len);
        regions.push((region_start, end));
    }

    if regions.is_empty() {
        return Some(PrescanResult::Empty);
    }

    if needs_forward_ctm {
        return build_ctm_regions(data, &text_positions, &mut gs_selects_font);
    }

    regions.sort_unstable_by_key(|r| r.0);
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for r in regions {
        if let Some(last) = merged.last_mut()
            && r.0 <= last.1
        {
            last.1 = last.1.max(r.1);
            continue;
        }
        merged.push(r);
    }

    // Only the font is carried into the regions below. ~keep
    if loses_state_outside(data, &merged) {
        return None;
    }

    if selects_font_outside(data, &merged, &mut gs_selects_font) {
        let starts: Vec<usize> = merged.iter().map(|&(start, _)| start).collect();
        let states = forward_scan_ctm(data, &starts, &mut gs_selects_font)?;
        return Some(PrescanResult::RegionsWithFonts {
            regions: merged,
            fonts: states.into_iter().map(|state| state.font).collect(),
        });
    }

    Some(PrescanResult::Regions(merged))
}

/// Whether parsing `regions` (sorted and disjoint) alone would give some text the wrong text state,
/// colour, transform or marked content: an operator before or between them sets one, or a `Q` there
/// closes a `q` around a region that set state.
///
/// Matches bare tokens, so one inside a string or comment also answers yes, which costs a full read
/// and nothing else.
fn loses_state_outside(data: &[u8], regions: &[(usize, usize)]) -> bool {
    let sets_state = |token: &[u8]| {
        matches!(
            token,
            b"Tc"
                | b"Tw"
                | b"Tz"
                | b"TL"
                | b"TD"
                | b"Ts"
                | b"Tr"
                | b"\""
                | b"rg"
                | b"g"
                | b"k"
                | b"cs"
                | b"sc"
                | b"scn"
                | b"RG"
                | b"G"
                | b"K"
                | b"CS"
                | b"SC"
                | b"SCN"
                | b"cm"
        )
    };
    let tokens = |range: std::ops::Range<usize>| data[range].split(|&b| is_whitespace_or_delimiter(b));
    let mut gap_start = 0;
    let mut region_set_state = false;
    regions.iter().any(|&(start, end)| {
        let lost = tokens(gap_start..start).any(|token| {
            sets_state(token) || matches!(token, b"BDC" | b"BMC" | b"EMC") || (token == b"Q" && region_set_state)
        });
        gap_start = end;
        region_set_state |= tokens(start..end).any(|token| sets_state(token) || matches!(token, b"Tf" | b"gs"));
        lost
    })
}

/// Whether a `Tf`, or a `gs` that selects a font, stands before or between `regions` (sorted and
/// disjoint). Parsing the regions alone would skip it, so their text would lose its font.
fn selects_font_outside(
    data: &[u8],
    regions: &[(usize, usize)],
    gs_selects_font: &mut dyn FnMut(&str) -> bool,
) -> bool {
    let mut gap_start = 0;
    regions.iter().any(|&(start, end)| {
        let gap = gap_start..start;
        gap_start = end;
        memchr::memchr2_iter(b'T', b'g', &data[gap.clone()]).any(|found| {
            let pos = gap.start + found;
            if data[pos] == b'T' {
                is_bounded_two_byte_operator(data, pos, b'f')
            } else {
                is_bounded_two_byte_operator(data, pos, b's')
                    && match gs_operand(data, pos) {
                        GsOperand::Name(name) => gs_selects_font(&name),
                        GsOperand::Missing => false,
                        GsOperand::Unavailable => true,
                    }
            }
        })
    })
}

/// The name operand of a `gs`.
enum GsOperand {
    Name(String),
    /// The lookup saw what precedes the operator and found no name.
    Missing,
    /// The lookup window could not establish the operand, so the caller must not assume none.
    Unavailable,
}

/// The decoded name operand of the `gs` at `pos`.
fn gs_operand(data: &[u8], pos: usize) -> GsOperand {
    let start = match lex_do_context(data, pos) {
        DoContext::Operator(Some(start)) => start,
        DoContext::Operator(None) | DoContext::InComment | DoContext::InName => return GsOperand::Missing,
        DoContext::Unknown | DoContext::EmptyWindow => return GsOperand::Unavailable,
    };
    match data[start + 1..pos].split(|&b| is_whitespace_or_delimiter(b)).next() {
        Some(name) => GsOperand::Name(crate::lexer::decode_name_escapes(name)),
        None => GsOperand::Missing,
    }
}

/// Whether `b` delimits a token boundary (whitespace or a PDF delimiter
/// byte), used to confirm a memchr hit is a real operator rather than a
/// substring inside another token. Pure code motion out of
/// prescan_text_regions. ~keep
fn is_boundary(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'\0' | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

/// Checks whether `data[pos..pos+2]` is a boundary-delimited two-byte
/// operator (e.g. `BT` or `Do`), used to filter memchr matches down to real
/// operators. Pure code motion out of prescan_text_regions's memchr loop,
/// generalized over the second byte. ~keep
fn is_bounded_two_byte_operator(data: &[u8], pos: usize, second_byte: u8) -> bool {
    let len = data.len();
    if pos + 1 >= len || data[pos + 1] != second_byte {
        return false;
    }
    let before_ok = pos == 0 || is_boundary(data[pos - 1]);
    let after_ok = pos + 2 >= len || is_boundary(data[pos + 2]);
    before_ok && after_ok
}

/// Builds CTM-aware text regions once the backward scan couldn't capture
/// full enclosing graphics-state context for at least one BT/Do position. At
/// least one BT was too far from the start of the stream for the backward
/// scan to capture all enclosing CTM context, so this runs a lightweight
/// forward scan to get the full graphics state at each BT/Do position.
///
/// Regions start at the BT/Do position itself (not the backward-scanned q)
/// to avoid q/Q nesting issues with the SaveState/RestoreState wrapping. The
/// forward scan also tracks font state so BT blocks that inherit fonts from
/// prior state get the correct Tf injected. Extends each region to include
/// preceding BDC/BMC and following EMC so that marked-content operators are
/// preserved in tagged PDFs, then merges overlapping regions (keeping the
/// state of the first). Pure code motion out of prescan_text_regions. ~keep
fn build_ctm_regions(
    data: &[u8],
    text_positions: &[usize],
    gs_selects_font: &mut dyn FnMut(&str) -> bool,
) -> Option<PrescanResult> {
    let len = data.len();
    // The state must be the one in force at the region start, not at the BT:
    // anything between the two is replayed when the region is parsed. A start
    // whose window holds an unbalanced `Q` falls back to the BT/Do itself, since
    // that `Q` would pop the SaveState wrapping the region. A `Do` region needs
    // its /Name operand, which the marked-content extension may not reach. ~keep
    let region_starts: Vec<usize> = text_positions
        .iter()
        .map(|&tp| {
            let mc = find_preceding_marked_content(data, tp);
            let start = if has_unbalanced_restore(data, mc, tp) { tp } else { mc };
            if data[tp] == b'D' {
                start.min(do_operand_start(data, tp))
            } else {
                start
            }
        })
        .collect();
    let states = forward_scan_ctm(data, &region_starts, gs_selects_font)?;

    let mut ctm_regions: Vec<(usize, usize)> = Vec::new();
    let mut et_search = EtSearch::default();
    let mut long_region_bytes = 0usize;
    for (&tp, &region_start) in text_positions.iter().zip(&region_starts) {
        let region_end = if data[tp] == b'B' {
            let et_end = et_search.find(data, tp + 2).unwrap_or(len);
            find_following_emc(data, et_end)
        } else {
            tp + 2
        };
        // Text objects that share one end give regions that overlap, and the check below reads each whole. The
        // long regions of a well-formed stream do not overlap, so they stay within its length. ~keep
        let region_len = region_end.min(len).saturating_sub(region_start);
        long_region_bytes += region_len.saturating_sub(SHORT_REGION_BYTES);
        if long_region_bytes > len {
            return None;
        }
        count_scan_steps(region_len);
        // A `Q` inside the region would pop a `q` the region does not contain,
        // so its text could not be parsed under the right graphics state. ~keep
        if has_unbalanced_restore(data, region_start, region_end) {
            return None;
        }
        ctm_regions.push((region_start, region_end.min(len)));
    }

    let mut indexed: Vec<((usize, usize), PrescanState)> = ctm_regions.into_iter().zip(states).collect();
    indexed.sort_by_key(|&(r, _)| r.0);

    let mut merged: Vec<(usize, usize)> = Vec::new();
    let mut merged_states: Vec<PrescanState> = Vec::new();

    for (r, state) in indexed {
        if let Some(last) = merged.last_mut()
            && r.0 <= last.1
        {
            last.1 = last.1.max(r.1);
            continue; // Merged — keep the state from the first region ~keep
        }
        merged.push(r);
        merged_states.push(state);
    }

    Some(PrescanResult::RegionsWithCtm {
        regions: merged,
        region_states: merged_states,
    })
}

/// Scan backwards from `pos` to find the start of the graphics state context.
///
/// Looks for the nearest unmatched `q` operator within a 4KB window,
/// handling nested `q`/`Q` pairs.
///
/// # Arguments
///
/// * `data` - Full content stream bytes
/// * `pos` - Byte offset to scan backwards from (typically a BT/Do position)
///
/// # Returns
///
/// `(offset, hit_limit)` where `offset` is the position of the nearest
/// unmatched `q` (or `pos` if none found), and `hit_limit` is true if the
/// 4KB scan window didn't reach the beginning of the data. When `hit_limit`
/// is true, there may be additional enclosing `q`/`cm` operators beyond
/// the window that affect the CTM.
/// Start of the name operand immediately preceding the operator at `pos`, a `Do` or a `gs`.
///
/// A prescan region that begins at the operator leaves the `/Name` behind, so
/// the region parses as a bare `Do` with no operand, the Form XObject is never
/// executed and its text is lost (xberg-io/xberg#3384). Returns `pos` when no
/// name precedes the operator.
fn do_operand_start(data: &[u8], pos: usize) -> usize {
    match lex_do_context(data, pos) {
        DoContext::Operator(Some(start)) => start,
        DoContext::Operator(None) | DoContext::InComment | DoContext::InName | DoContext::EmptyWindow => pos,
        DoContext::Unknown => backward_do_operand_start(data, pos),
    }
}

/// What the `Do` candidate at a position is, per a forward lex of the lines before it.
enum DoContext {
    /// An operator; holds the start of the `/Name` operand directly before it.
    Operator(Option<usize>),
    /// The two bytes sit inside a `%` comment, so they are not an operator.
    InComment,
    /// The two bytes are the tail of a name token such as `/Do`.
    InName,
    /// No line boundary within the window, so the lex has no safe starting point, or a string or array that does
    /// not end before the position, so the lex cannot tell what the position is part of.
    Unknown,
    /// The window opens inside a long line and holds nothing before the operator, so an operand
    /// may sit earlier on that line.
    EmptyWindow,
}

/// Bytes before a `Do` that the forward lex reads.
const DO_LEX_WINDOW: usize = 1024;

/// Lexes forward from a line start shortly before `pos` with the lexer's own
/// white space (NUL included) and comment rules, which a backward walk cannot
/// apply: a `%` is only a comment start when read from its line's start.
fn lex_do_context(data: &[u8], pos: usize) -> DoContext {
    let floor = pos.saturating_sub(DO_LEX_WINDOW);
    let mut i = floor;
    if floor > 0 {
        match data[floor..pos].iter().position(|&b| b == b'\n' || b == b'\r') {
            Some(rel) => i = floor + rel + 1,
            None => return DoContext::Unknown,
        }
    }
    let mut name: Option<usize> = None;
    let mut saw_token = false;
    while i < pos {
        match data[i] {
            b if is_whitespace(b) => i += 1,
            b'%' => {
                i = skip_comment(data, i);
                if i >= pos {
                    return DoContext::InComment;
                }
            }
            b'/' => {
                saw_token = true;
                let start = i;
                i = skip_name_raw(data, i);
                if i > pos {
                    return DoContext::InName;
                }
                name = Some(start);
            }
            b'(' => {
                saw_token = true;
                name = None;
                let Some(end) = skip_literal_string_raw(&data[..pos], i) else {
                    return DoContext::Unknown;
                };
                i = end;
            }
            b'[' => {
                saw_token = true;
                name = None;
                let Some(end) = skip_array_raw(&data[..pos], i) else {
                    return DoContext::Unknown;
                };
                i = end;
            }
            b'<' | b'>' | b']' | b')' | b'{' | b'}' => {
                saw_token = true;
                name = None;
                i += 1;
            }
            _ => {
                saw_token = true;
                name = None;
                while i < pos && !is_whitespace_or_delimiter(data[i]) {
                    i += 1;
                }
            }
        }
    }
    if floor > 0 && !saw_token {
        return DoContext::EmptyWindow;
    }
    DoContext::Operator(name)
}

/// Backward walk used when `lex_do_context` cannot tell. It cannot see a comment
/// between the name and the operator.
fn backward_do_operand_start(data: &[u8], pos: usize) -> usize {
    let mut end = pos;
    while end > 0 && is_whitespace(data[end - 1]) {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && !is_boundary(data[start - 1]) {
        start -= 1;
    }
    if start > 0 && data[start - 1] == b'/' {
        start - 1
    } else {
        pos
    }
}

fn find_region_start(data: &[u8], pos: usize) -> (usize, bool) {
    // Simple backward scan: find the nearest line that starts with 'q' or
    // the beginning of data. We limit backward scan to 4KB for performance. ~keep
    let scan_start = pos.saturating_sub(4096);
    let region = &data[scan_start..pos];

    let mut q_depth: i32 = 0;
    let mut best_q_pos = pos;
    // A `cm` operator encountered while `q_depth == 0` sits outside any
    // enclosing `q`/`Q` bracket this scan can see — a common CAD-exporter
    // pattern is a single top-level `cm` right at the start of the stream
    // (no `q` at all) establishing a scale/offset for everything after it.
    // This function only tracks `q`/`Q`, so on its own it would report
    // `best_q_pos == pos` (nothing found) and, if the scan also reached
    // byte 0, `hit_limit == false` — silently discarding that transform. ~keep
    let mut saw_top_level_cm = false;
    let mut i = region.len();

    while i > 0 {
        i -= 1;
        let b = region[i];

        if b == b'q' || b == b'Q' {
            let abs_pos = scan_start + i;
            if is_bounded_q_or_capital_q(region, i) {
                if b == b'Q' {
                    q_depth += 1;
                } else if q_depth > 0 {
                    q_depth -= 1;
                } else {
                    best_q_pos = abs_pos;
                    break;
                }
            }
        } else if b == b'm' && i > 0 && region[i - 1] == b'c' && q_depth == 0 {
            let tok_start = i - 1;
            if is_bounded_top_level_cm(region, tok_start, i) {
                saw_top_level_cm = true;
            }
        }
    }

    // We can only guarantee complete CTM context if we scanned all the way
    // to the beginning of the data. Even if we found an unmatched 'q' within
    // 4KB, there may be additional enclosing q/cm operators before the scan
    // window that establish scaling transforms we're missing. A top-level
    // `cm` visible in the scanned window but outside any `q`/`Q` this
    // function tracks needs the same fallback, even when the scan reached
    // byte 0 of the stream. ~keep
    let hit_limit = scan_start > 0 || saw_top_level_cm;
    (best_q_pos, hit_limit)
}

/// Boundary check for a `q`/`Q` operator candidate during find_region_start's
/// backward scan: the operator must be delimited by whitespace/closing-delim
/// bytes before and whitespace/opening-delim/numeric bytes after, since a
/// bare `q`/`Q` byte can appear inside a longer token. Pure code motion out
/// of find_region_start. ~keep
fn is_bounded_q_or_capital_q(region: &[u8], i: usize) -> bool {
    let before_ok = i == 0 || {
        let prev = region[i - 1];
        prev.is_ascii_whitespace() || matches!(prev, b')' | b'>' | b']')
    };
    let after_ok = i + 1 >= region.len() || {
        let next = region[i + 1];
        next.is_ascii_whitespace()
            || matches!(next, b'(' | b'<' | b'[' | b'/' | b'%')
            || next.is_ascii_digit()
            || next == b'-'
            || next == b'.'
    };
    before_ok && after_ok
}

/// Boundary check for a top-level `cm` operator candidate during
/// find_region_start's backward scan. Pure code motion out of
/// find_region_start. ~keep
fn is_bounded_top_level_cm(region: &[u8], tok_start: usize, i: usize) -> bool {
    let before_ok = tok_start == 0 || {
        let prev = region[tok_start - 1];
        prev.is_ascii_whitespace() || matches!(prev, b')' | b'>' | b']')
    };
    let after_ok = i + 1 >= region.len() || {
        let next = region[i + 1];
        next.is_ascii_whitespace() || next == b'%'
    };
    before_ok && after_ok
}

/// Start of the `<< ... >>` dictionary ending at `end`, matching nested pairs, or
/// `None` when it is not closed above `floor`.
fn dict_start(data: &[u8], end: usize, floor: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut p = end;
    while p > floor {
        let pair = if p >= floor + 2 {
            &data[p - 2..p]
        } else {
            &data[p - 1..p]
        };
        match pair {
            b">>" => {
                depth += 1;
                p -= 2;
            }
            b"<<" => {
                depth -= 1;
                p -= 2;
                if depth == 0 {
                    return Some(p);
                }
            }
            _ => p -= 1,
        }
    }
    None
}

/// Start of the operands of the BDC/BMC at `op_start`: the tag name and, for BDC,
/// the properties name or `<< ... >>` dictionary. Walking back over operands
/// rather than to the line start keeps a preceding operator whose operand list
/// wraps onto this line (`1 0 0 1\n4 4.29 cm /P BDC`) out of the region. Falls
/// back to the line start when the operands do not parse, and never goes below
/// `floor`.
fn marked_content_operands_start(data: &[u8], op_start: usize, floor: usize) -> usize {
    let skip_ws = |mut p: usize| {
        while p > floor && data[p - 1].is_ascii_whitespace() {
            p -= 1;
        }
        p
    };
    let name_start = |end: usize| {
        let mut p = end;
        while p > floor
            && !data[p - 1].is_ascii_whitespace()
            && !matches!(data[p - 1], b'/' | b'<' | b'>' | b'[' | b']' | b'(' | b')')
        {
            p -= 1;
        }
        (p > floor && data[p - 1] == b'/').then(|| p - 1)
    };
    let is_bdc = data[op_start + 1] == b'D';
    let operands = (|| {
        let mut p = skip_ws(op_start);
        if !is_bdc {
            return name_start(p);
        }
        if p >= floor + 2 && &data[p - 2..p] == b">>" {
            p = dict_start(data, p, floor)?;
        } else {
            p = name_start(p)?;
        }
        let tag_end = skip_ws(p);
        if tag_end == p {
            return None;
        }
        name_start(tag_end)
    })();
    operands.unwrap_or_else(|| {
        let mut line_start = op_start;
        while line_start > floor && data[line_start - 1] != b'\n' && data[line_start - 1] != b'\r' {
            line_start -= 1;
        }
        line_start
    })
}

/// Scan backward from `pos` to find any immediately preceding BDC/BMC operator.
/// Returns the position of the BDC/BMC if found within 256 bytes, otherwise `pos`.
fn find_preceding_marked_content(data: &[u8], pos: usize) -> usize {
    let scan_start = pos.saturating_sub(256);
    let mut i = pos;
    while i > scan_start {
        i -= 1;
        if data[i] == b'C' && i >= 2 && data[i - 2] == b'B' && (data[i - 1] == b'D' || data[i - 1] == b'M') {
            let op_start = i - 2;
            let before_ok = op_start == 0 || !data[op_start - 1].is_ascii_alphanumeric();
            let after_ok = i + 1 >= data.len() || !data[i + 1].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return marked_content_operands_start(data, op_start, scan_start);
            }
        }
    }
    pos
}

/// Offset just past the inline image whose `BI` ends at `after_bi`, or `end` when the image is not
/// closed within `data[..end]`.
fn inline_image_end(strings: &mut StringEnds<'_>, data: &[u8], after_bi: usize, end: usize) -> usize {
    skip_inline_image_scan(strings, &data[..end], after_bi.min(end))
}

/// Whether `data[start..end]` contains a `Q` operator with no matching `q`
/// before it. Strings, names, comments and inline-image payloads are skipped,
/// so a `Q` inside a string operand or a `/Q` name is not counted.
fn has_unbalanced_restore(data: &[u8], start: usize, end: usize) -> bool {
    let end = end.min(data.len());
    let mut depth: i32 = 0;
    let mut i = start;
    let mut strings = StringEnds::new(&data[..end]);
    while i < end {
        match data[i] {
            b'(' => {
                i = match strings.end(i) {
                    StringEnd::Closed(e) | StringEnd::Recovered(e) => e,
                    StringEnd::Unclosed => end,
                };
            }
            b'%' => {
                while i < end && !matches!(data[i], b'\r' | b'\n') {
                    i += 1;
                }
            }
            b'/' => {
                i += 1;
                while i < end && !is_whitespace_or_delimiter(data[i]) {
                    i += 1;
                }
            }
            b'B' if data.get(i + 1) == Some(&b'I')
                && (i == 0 || is_whitespace_or_delimiter(data[i - 1]))
                && data.get(i + 2).is_some_and(|&b| is_whitespace_or_delimiter(b)) =>
            {
                i = inline_image_end(&mut strings, data, i + 2, end);
            }
            b'q' | b'Q' => {
                let before_ok = i == 0 || is_whitespace_or_delimiter(data[i - 1]);
                let after_ok = i + 1 >= data.len() || is_whitespace_or_delimiter(data[i + 1]);
                if before_ok && after_ok {
                    if data[i] == b'q' {
                        depth += 1;
                    } else {
                        depth -= 1;
                        if depth < 0 {
                            return true;
                        }
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    false
}

/// Scan forward from `pos` to find any immediately following EMC operator.
/// Returns the position after the EMC if found within 256 bytes, otherwise `pos`.
fn find_following_emc(data: &[u8], pos: usize) -> usize {
    let scan_end = (pos + 256).min(data.len());
    let mut i = pos;
    while i + 2 < scan_end {
        if data[i] == b'E' && data[i + 1] == b'M' && data[i + 2] == b'C' {
            let before_ok = i == 0 || data[i - 1].is_ascii_whitespace();
            let after_ok = i + 3 >= data.len() || data[i + 3].is_ascii_whitespace();
            if before_ok && after_ok {
                return i + 3;
            }
        }
        i += 1;
    }
    pos
}

/// A region up to this long costs the restore check a fixed amount, so it does not count against the budget of
/// [`build_ctm_regions`].
const SHORT_REGION_BYTES: usize = 1024;

/// [`find_matching_et`] for starts that do not decrease: one search answers every later start before the `ET` it
/// found, and a search that found none answers every later start.
#[derive(Default)]
struct EtSearch {
    /// The start of the last search and its answer.
    last: Option<(usize, Option<usize>)>,
}

impl EtSearch {
    fn find(&mut self, data: &[u8], start: usize) -> Option<usize> {
        if let Some((from, end)) = self.last
            && start >= from
            && end.is_none_or(|end| start + 2 <= end)
        {
            return end;
        }
        let end = find_matching_et(data, start);
        count_scan_steps(end.unwrap_or(data.len()).saturating_sub(start));
        self.last = Some((start, end));
        end
    }
}

/// Find the position after matching "ET" for a BT starting at `start`.
fn find_matching_et(data: &[u8], start: usize) -> Option<usize> {
    let mut offset = start;
    let len = data.len();
    loop {
        let rel = memchr::memchr(b'E', &data[offset..])?;
        let pos = offset + rel;
        offset = pos + 1;
        if pos + 1 < len && data[pos + 1] == b'T' {
            let before_ok = pos == 0
                || data[pos - 1].is_ascii_whitespace()
                || matches!(data[pos - 1], b')' | b'>' | b']' | b'}' | b'/' | b'%');
            let after_ok = pos + 2 >= len || {
                let next = data[pos + 2];
                next.is_ascii_whitespace() || matches!(next, b'(' | b'<' | b'[' | b'/' | b'%')
            };
            if before_ok && after_ok {
                return Some(pos + 2);
            }
        }
    }
}

/// Runs the per-region CTM/font/text-state injection for
/// `PrescanResult::RegionsWithCtm`: wraps each region in
/// `SaveState`/`RestoreState` so state from one region doesn't leak into the
/// next, and injects the graphics state the forward scan captured before
/// parsing the region itself. Pure code motion out of
/// `parse_and_execute_text_only`'s `RegionsWithCtm` match arm. ~keep
fn run_regions_with_ctm<F>(
    data: &[u8],
    max_operators: usize,
    regions: &[(usize, usize)],
    region_states: &[PrescanState],
    handler: &mut F,
) -> Result<()>
where
    F: FnMut(Operator) -> Result<()>,
{
    for (i, (start, end)) in regions.iter().enumerate() {
        let state = &region_states[i];
        let (a, b, c, d, e, f) = state.ctm;
        handler(Operator::SaveState)?;
        handler(Operator::Cm { a, b, c, d, e, f })?;
        // Re-inject inherited fill color: glyph color reads the
        // fill state, which the region wrap would otherwise
        // reset to black. Space first so components are
        // interpreted in the right color space. ~keep
        if let Some(ref name) = state.fill_space {
            handler(Operator::SetFillColorSpace { name: name.clone() })?;
        }
        if let Some(ref op) = state.fill_op {
            handler(op.clone())?;
        }
        // Inject font state if the forward scan tracked one.
        // This handles BT blocks that inherit Tf from a prior
        // scope instead of setting their own. ~keep
        if let Some(font) = &state.font {
            handler(font.operator())?;
        }
        // Re-inject inherited text state the same way. These
        // parameters persist across BT/ET, so a region may rely
        // on a value set by an earlier region — which the
        // SaveState/RestoreState wrap would otherwise reset.
        // Only non-default values are injected, keeping the
        // operator stream unchanged for the common case. ~keep
        let ts = &state.text;
        if ts.char_spacing != 0.0 {
            handler(Operator::Tc {
                char_space: ts.char_spacing,
            })?;
        }
        if ts.word_spacing != 0.0 {
            handler(Operator::Tw {
                word_space: ts.word_spacing,
            })?;
        }
        if ts.horiz_scaling != 100.0 {
            handler(Operator::Tz {
                scale: ts.horiz_scaling,
            })?;
        }
        if ts.leading != 0.0 {
            handler(Operator::TL { leading: ts.leading })?;
        }
        if ts.rise != 0.0 {
            handler(Operator::Ts { rise: ts.rise })?;
        }
        if ts.render_mode != 0 {
            handler(Operator::Tr { render: ts.render_mode })?;
        }
        parse_region_text_only(&data[*start..*end], max_operators, handler, true)?;
        handler(Operator::RestoreState)?;
    }
    Ok(())
}

/// Streaming text-only parser: parse operators and call handler immediately.
///
/// Each operator is passed to `handler` as soon as it's parsed, eliminating the
/// intermediate operator vector (which can be 16MB+ for graphics-heavy pages).
///
/// Not equivalent to [`parse_content_stream_text_only`]: for streams over 256KB
/// this parser prescans for text regions and reconstructs the graphics state
/// around each one by injecting synthetic `q`/`cm`/`Tf`/`Q` operators, while the
/// vec-building parser walks the whole stream sequentially. The two can emit the
/// same text operators and still leave the handler with a different CTM, and
/// they truncate differently on hostile bytes between text regions. Extraction
/// must route every mode through this parser (see
/// `TextExtractor::run_content_stream`).
pub fn parse_and_execute_text_only<F>(data: &[u8], handler: F) -> Result<()>
where
    F: FnMut(Operator) -> Result<()>,
{
    parse_and_execute_text_only_with_fonts(data, MAX_OPERATORS, &mut |_| false, handler)
}

/// [`parse_and_execute_text_only`] for a caller that knows the stream's resources:
/// `gs_selects_font` says whether a `gs` selects a font, so the prescan of a large stream carries
/// that font into later text objects as it carries a `Tf`.
pub(crate) fn parse_and_execute_text_only_with_fonts<F>(
    data: &[u8],
    max_operators: usize,
    gs_selects_font: &mut dyn FnMut(&str) -> bool,
    mut handler: F,
) -> Result<()>
where
    F: FnMut(Operator) -> Result<()>,
{
    let max_operators = crate::limits::operator_cap(max_operators);
    // For large streams (>256KB), use SIMD pre-scan to identify text regions. ~keep
    // This avoids byte-by-byte scanning of megabytes of path/color operators.
    if data.len() > 256 * 1024
        && let Some(result) = prescan_text_regions(data, max_operators, gs_selects_font)
    {
        match result {
            PrescanResult::Empty => return Ok(()),
            PrescanResult::Regions(regions) => {
                for (start, end) in &regions {
                    parse_region_text_only(&data[*start..*end], max_operators, &mut handler, false)?;
                }
                return Ok(());
            }
            PrescanResult::RegionsWithFonts { regions, fonts } => {
                for ((start, end), font) in regions.iter().zip(&fonts) {
                    if let Some(font) = font {
                        handler(font.operator())?;
                    }
                    parse_region_text_only(&data[*start..*end], max_operators, &mut handler, false)?;
                }
                return Ok(());
            }
            PrescanResult::RegionsWithCtm { regions, region_states } => {
                return run_regions_with_ctm(data, max_operators, &regions, &region_states, &mut handler);
            }
        }
    }

    let mut input = data;
    let mut strings = StringEnds::new(data);
    let mut consecutive_errors: usize = 0;
    let mut inside_text = false;
    let mut op_count: usize = 0;

    while !input.is_empty() {
        // Skip leading whitespace (inline — both fast parser and scan_graphics
        // also handle whitespace, but this covers the initial entry and error
        // recovery paths without nom overhead). ~keep
        while !input.is_empty() && input[0].is_ascii_whitespace() {
            input = &input[1..];
        }
        if input.is_empty() {
            break;
        }

        if op_count >= max_operators {
            push_operator_cap_warning(max_operators);
            break;
        }

        if inside_text {
            // Try fast path first (3-5x faster for common text operators) ~keep
            match parse_inside_text_operator(&mut strings, input) {
                Ok((rest, op)) => {
                    if matches!(op, Operator::EndText) {
                        inside_text = false;
                    }
                    handler(op)?;
                    op_count += 1;
                    input = rest;
                    consecutive_errors = 0;
                }
                Err(()) => {
                    consecutive_errors += 1;
                    if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                        crate::diagnostics::diag_warn!(
                            count = MAX_CONSECUTIVE_ERRORS,
                            bytes = input.len(),
                            "content stream had too many consecutive parse errors; bailing out"
                        );
                        break;
                    }
                    if input.len() > 1 {
                        input = &input[strings.resync_len(input)..];
                    } else {
                        break;
                    }
                }
            }
        } else {
            let should_continue = handle_graphics_region_step(
                &mut strings,
                &mut input,
                &mut consecutive_errors,
                &mut op_count,
                &mut inside_text,
                &mut handler,
            )?;
            if !should_continue {
                break;
            }
        }
    }

    Ok(())
}

/// Parses one operator inside a `BT`/`ET` text block, trying the fast
/// text-operator parser first and falling back to the full nom-based parser
/// so both paths agree on operator semantics. Pure code motion out of the
/// `inside_text` branch shared by `parse_and_execute_text_only` and
/// `parse_region_text_only` (both parsers already required the two paths to
/// produce identical results for text operators). ~keep
fn parse_inside_text_operator<'a>(
    strings: &mut StringEnds<'_>,
    input: &'a [u8],
) -> std::result::Result<(&'a [u8], Operator), ()> {
    if let Some((rest, op)) = parse_text_operator_fast(input) {
        return Ok((rest, op));
    }
    parse_operator_with_operands(strings, input).map_err(|_| ())
}

/// Replays operators from `deferred_start` up to (but not including)
/// `trigger_start`, routing each through `emit` and counting them into
/// `op_count`. Used when the graphics-region scanner defers CTM-affecting
/// operators (q/cm/Q) ahead of a BT/BI/Do trigger it hasn't consumed yet.
/// Pure code motion, generalized over the emit callback so both the
/// streaming (`FnMut(Operator) -> Result<()>`) and marked-content-tracking
/// callers can share it. ~keep
fn replay_deferred_operators_with(
    strings: &mut StringEnds,
    deferred_start: &[u8],
    trigger_start: &[u8],
    op_count: &mut usize,
    mut emit: impl FnMut(Operator) -> Result<()>,
) -> Result<()> {
    let mut remaining = deferred_start;
    while remaining.len() > trigger_start.len() {
        match parse_operator_with_operands(strings, remaining) {
            Ok((rest2, op)) => {
                emit(op)?;
                *op_count += 1;
                remaining = rest2;
            }
            Err(_) => {
                if remaining.len() > 1 {
                    remaining = &remaining[strings.resync_len(remaining)..];
                } else {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Handles one iteration of `parse_and_execute_text_only`'s outer loop while
/// outside a `BT`/`ET` text block: dispatches on `scan_graphics_region` and
/// invokes `handler` for any operator it should emit. Returns `false` when
/// the caller's loop should stop (end of data or too many consecutive
/// errors). Pure code motion out of its `else` branch. ~keep
fn handle_graphics_region_step<F>(
    strings: &mut StringEnds,
    input: &mut &[u8],
    consecutive_errors: &mut usize,
    op_count: &mut usize,
    inside_text: &mut bool,
    handler: &mut F,
) -> Result<bool>
where
    F: FnMut(Operator) -> Result<()>,
{
    match scan_graphics_region(strings, input, consecutive_errors) {
        ScanResult::EndOfData => Ok(false),
        ScanResult::FoundBT { rest } => {
            handler(Operator::BeginText)?;
            *op_count += 1;
            *input = rest;
            *inside_text = true;
            Ok(true)
        }
        ScanResult::InlineImage { rest } => {
            match parse_inline_image(strings, rest) {
                Ok((rest2, _)) => *input = rest2,
                Err(_) => *input = rest,
            }
            Ok(true)
        }
        ScanResult::NeedFullParse {
            operand_start,
            after_op,
        } => {
            match parse_operator_with_operands(strings, operand_start) {
                Ok((rest2, op)) => {
                    handler(op)?;
                    *op_count += 1;
                    *input = rest2;
                }
                Err(_) => *input = after_op,
            }
            Ok(true)
        }
        ScanResult::DeferredThenText {
            deferred_start,
            trigger_start,
        } => {
            replay_deferred_operators_with(strings, deferred_start, trigger_start, op_count, &mut *handler)?;
            *input = trigger_start;
            *consecutive_errors = 0;
            Ok(true)
        }
        ScanResult::SimpleOp { op, rest } => {
            handler(op)?;
            *op_count += 1;
            *input = rest;
            Ok(true)
        }
        ScanResult::TooManyErrors { remaining } => {
            crate::diagnostics::diag_warn!(
                count = MAX_CONSECUTIVE_ERRORS,
                bytes = remaining.len(),
                "content stream had too many consecutive parse errors; bailing out"
            );
            Ok(false)
        }
    }
}

/// Parse a sub-region of a content stream for text operators.
/// Used by the pre-scan path to parse only identified text-bearing regions.
///
/// Each region is bracketed in `SaveState`/`RestoreState` by the caller, and
/// CTM/font state is injected fresh per region — but the marked-content
/// stack gets no such treatment, and a scope this region *opens* (BDC/BMC)
/// without also *closing* (EMC) before the region ends would otherwise leak
/// into every subsequent region indefinitely. This is fatal when
/// the tag is `/PlacedPDF`: `is_content_suppressed` stays true forever,
/// discarding all remaining text on the page. Tracks this region's own
/// BDC/BMC vs EMC balance and emits synthetic `EndMarkedContent` operators
/// for anything still open when the region ends — closing only what THIS
/// region itself opened, never touching scopes open when it started (the
/// safer half of a full cross-region marked-content-state carry, which
/// isn't needed for the reported failure mode: it can only ever end scopes
/// this region opened, never fabricate a scope's original tag/properties).
fn parse_region_text_only<F>(data: &[u8], max_operators: usize, handler: &mut F, bracketed: bool) -> Result<()>
where
    F: FnMut(Operator) -> Result<()>,
{
    let mut input = data;
    let mut strings = StringEnds::new(data);
    let mut progress = RegionProgress::default();
    let mut mc_depth: u32 = 0;
    let mut q_depth: u32 = 0;
    let mut call = |op: Operator, handler: &mut F| -> Result<()> {
        match &op {
            Operator::BeginMarkedContent { .. } | Operator::BeginMarkedContentDict { .. } => {
                mc_depth += 1;
            }
            Operator::EndMarkedContent => {
                mc_depth = mc_depth.saturating_sub(1);
            }
            Operator::SaveState if bracketed => {
                q_depth += 1;
            }
            Operator::RestoreState if bracketed => {
                // A `Q` whose `q` lies outside this region would pop the
                // SaveState the caller wrapped it in and leak this region's
                // CTM into every later region.
                if q_depth == 0 {
                    return Ok(());
                }
                q_depth -= 1;
            }
            _ => {}
        }
        handler(op)
    };

    while !input.is_empty() {
        while !input.is_empty() && input[0].is_ascii_whitespace() {
            input = &input[1..];
        }
        if input.is_empty() {
            break;
        }

        if progress.op_count >= max_operators {
            break;
        }

        if progress.inside_text {
            match parse_inside_text_operator(&mut strings, input) {
                Ok((rest, op)) => {
                    if matches!(op, Operator::EndText) {
                        progress.inside_text = false;
                    }
                    call(op, handler)?;
                    progress.op_count += 1;
                    input = rest;
                    progress.consecutive_errors = 0;
                }
                Err(()) => {
                    progress.consecutive_errors += 1;
                    if progress.consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                        break;
                    }
                    if input.len() > 1 {
                        input = &input[strings.resync_len(input)..];
                    } else {
                        break;
                    }
                }
            }
        } else {
            let should_continue =
                handle_graphics_region_step_tracked(&mut strings, &mut input, &mut progress, handler, &mut call)?;
            if !should_continue {
                break;
            }
        }
    }

    // Balance any marked-content scope this region opened but did not
    // close (BDC/BMC with no matching EMC before the region ended) — see
    // the function doc comment. Closing only what this region itself
    // opened is always safe: it never affects a scope that was already
    // open when the region started. ~keep
    for _ in 0..mc_depth {
        handler(Operator::EndMarkedContent)?;
    }

    for _ in 0..q_depth {
        handler(Operator::RestoreState)?;
    }

    Ok(())
}

/// Replays operators from `deferred_start` up to (but not including)
/// `trigger_start`, routing each through `call` (which tracks marked-content
/// depth) and `handler`. Used when the graphics-region scanner defers
/// CTM-affecting operators (q/cm/Q) ahead of a BT/BI/Do trigger it hasn't
/// consumed yet. Pure code motion out of `parse_region_text_only`. ~keep
fn replay_deferred_operators_tracked<F>(
    strings: &mut StringEnds,
    deferred_start: &[u8],
    trigger_start: &[u8],
    op_count: &mut usize,
    handler: &mut F,
    call: &mut impl FnMut(Operator, &mut F) -> Result<()>,
) -> Result<()>
where
    F: FnMut(Operator) -> Result<()>,
{
    let mut remaining = deferred_start;
    while remaining.len() > trigger_start.len() {
        match parse_operator_with_operands(strings, remaining) {
            Ok((rest2, op)) => {
                call(op, handler)?;
                *op_count += 1;
                remaining = rest2;
            }
            Err(_) => {
                if remaining.len() > 1 {
                    remaining = &remaining[strings.resync_len(remaining)..];
                } else {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// The counters of one `parse_region_text_only` loop, passed to the graphics
/// step as one value. ~keep
#[derive(Default)]
struct RegionProgress {
    consecutive_errors: usize,
    op_count: usize,
    inside_text: bool,
}

/// Handles one iteration of `parse_region_text_only`'s outer loop while
/// outside a `BT`/`ET` text block: dispatches on `scan_graphics_region` and
/// routes any operator it should emit through `call` (which tracks
/// marked-content depth). Returns `false` when the caller's loop should stop
/// (end of data or too many consecutive errors). Pure code motion out of its
/// `else` branch. ~keep
fn handle_graphics_region_step_tracked<F>(
    strings: &mut StringEnds,
    input: &mut &[u8],
    progress: &mut RegionProgress,
    handler: &mut F,
    call: &mut impl FnMut(Operator, &mut F) -> Result<()>,
) -> Result<bool>
where
    F: FnMut(Operator) -> Result<()>,
{
    match scan_graphics_region(strings, input, &mut progress.consecutive_errors) {
        ScanResult::EndOfData => Ok(false),
        ScanResult::FoundBT { rest } => {
            call(Operator::BeginText, handler)?;
            progress.op_count += 1;
            *input = rest;
            progress.inside_text = true;
            Ok(true)
        }
        ScanResult::InlineImage { rest } => {
            match parse_inline_image(strings, rest) {
                Ok((rest2, _)) => *input = rest2,
                Err(_) => *input = rest,
            }
            Ok(true)
        }
        ScanResult::NeedFullParse {
            operand_start,
            after_op,
        } => {
            match parse_operator_with_operands(strings, operand_start) {
                Ok((rest2, op)) => {
                    call(op, handler)?;
                    progress.op_count += 1;
                    *input = rest2;
                }
                Err(_) => *input = after_op,
            }
            Ok(true)
        }
        ScanResult::DeferredThenText {
            deferred_start,
            trigger_start,
        } => {
            replay_deferred_operators_tracked(
                strings,
                deferred_start,
                trigger_start,
                &mut progress.op_count,
                handler,
                call,
            )?;
            *input = trigger_start;
            progress.consecutive_errors = 0;
            Ok(true)
        }
        ScanResult::SimpleOp { op, rest } => {
            call(op, handler)?;
            progress.op_count += 1;
            *input = rest;
            Ok(true)
        }
        ScanResult::TooManyErrors { .. } => Ok(false),
    }
}

/// Image-only content stream parser: skips BT/ET text blocks entirely.
///
/// Only fully parses operators relevant to image extraction:
/// `cm`, `q`, `Q`, `Do`, `BI`/`ID`/`EI` (inline images).
/// All text and graphics drawing operators are skipped.
pub fn parse_content_stream_images_only(data: &[u8]) -> Result<Vec<Operator>> {
    parse_image_operators(data, MAX_OPERATORS, None)
}

/// [`parse_content_stream_images_only`] under a document's operator cap and interrupt.
pub(crate) fn parse_content_stream_images_only_with_limit(
    data: &[u8],
    limits: &ResourceLimits,
) -> Result<Vec<Operator>> {
    parse_image_operators(data, limits.max_operators, limits.interrupt())
}

fn parse_image_operators(data: &[u8], max_operators: usize, interrupt: Option<&Interrupt>) -> Result<Vec<Operator>> {
    check_interrupt_at(interrupt, 0)?;
    let max_operators = crate::limits::operator_cap(max_operators);
    let mut operators = Vec::with_capacity(256);
    let mut input = data;
    let mut consecutive_errors: usize = 0;
    let mut inside_text = false;
    let mut next_check = INTERRUPT_STRIDE;
    let mut strings = StringEnds::new(data);

    while !input.is_empty() {
        if let Ok((rest, _)) = multispace0::<&[u8], nom::error::Error<&[u8]>>.parse(input) {
            input = rest;
        }
        if input.is_empty() {
            break;
        }

        if operators.len() >= max_operators {
            break;
        }
        // One step can add several operators, so the count may pass a multiple of the stride. ~keep
        if operators.len() >= next_check {
            check_interrupt_at(interrupt, 0)?;
            next_check = operators.len() + INTERRUPT_STRIDE;
        }

        if inside_text {
            match scan_to_et(&mut strings, data.len() - input.len()) {
                Some(rest) => {
                    input = rest;
                    inside_text = false;
                    consecutive_errors = 0;
                }
                None => break,
            }
        } else {
            match scan_graphics_region(&mut strings, input, &mut consecutive_errors) {
                ScanResult::EndOfData => break,
                ScanResult::FoundBT { rest } => {
                    input = rest;
                    inside_text = true;
                }
                ScanResult::InlineImage { rest } => match parse_inline_image(&mut strings, rest) {
                    Ok((rest2, op)) => {
                        operators.push(op);
                        input = rest2;
                    }
                    Err(_) => input = rest,
                },
                ScanResult::NeedFullParse {
                    operand_start,
                    after_op,
                } => match parse_operator_with_operands(&mut strings, operand_start) {
                    Ok((rest2, op)) => {
                        operators.push(op);
                        input = rest2;
                    }
                    Err(_) => input = after_op,
                },
                ScanResult::DeferredThenText {
                    deferred_start,
                    trigger_start,
                } => {
                    replay_deferred_operators(&mut strings, deferred_start, trigger_start, &mut operators);
                    input = trigger_start;
                    consecutive_errors = 0;
                }
                ScanResult::SimpleOp { op, rest } => {
                    operators.push(op);
                    input = rest;
                }
                ScanResult::TooManyErrors { .. } => break,
            }
        }
    }

    Ok(operators)
}

/// Skip forward until we find the ET operator (end text).
/// Returns the remaining input after ET, or None if not found. The search starts at `from` in the stream of
/// `strings`, which the caller keeps for the whole stream so that each string is scanned once.
fn scan_to_et<'a>(strings: &mut StringEnds<'a>, from: usize) -> Option<&'a [u8]> {
    let data = strings.data();
    let mut i = from;
    while i + 1 < data.len() {
        if data[i] == b'%' {
            while i < data.len() && !matches!(data[i], b'\r' | b'\n') {
                i += 1;
            }
            continue;
        }
        if data[i] == b'E' && data[i + 1] == b'T' {
            let before_ok =
                i == from || data[i - 1].is_ascii_whitespace() || data[i - 1] == b')' || data[i - 1] == b'>';
            let after_ok = i + 2 >= data.len() || data[i + 2].is_ascii_whitespace() || data[i + 2] == b'%';
            if before_ok && after_ok {
                return Some(&data[i + 2..]);
            }
        }
        if data[i] == b'(' {
            i = skip_literal_string_for_et_scan(strings, i);
            continue;
        }
        if data[i] == b'<' {
            i = skip_angle_object_for_et_scan(strings, i);
            continue;
        }
        i += 1;
    }
    None
}

/// Skips a literal string starting at `(` in `scan_to_et`'s ET search,
/// honoring nested parens and backslash escapes so a `)` inside a string
/// doesn't terminate it early. Pure code motion out of `scan_to_et`. ~keep
fn skip_literal_string_for_et_scan(strings: &mut StringEnds, start: usize) -> usize {
    match strings.end(start) {
        StringEnd::Closed(end) | StringEnd::Recovered(end) => end,
        StringEnd::Unclosed => strings.data().len(),
    }
}

/// Skips the dictionary or hex string that opens at `data[start]` (a `<`) in `scan_to_et`'s ET search. One that
/// never closes ends at a stop line, as a string does. A dictionary that closes or has no end moves on by one
/// byte, so that its second `<` reads as a hex string, as before; a hex string with no end takes the rest of the
/// data. ~keep
fn skip_angle_object_for_et_scan(strings: &mut StringEnds, start: usize) -> usize {
    if strings.data().get(start + 1) == Some(&b'<') {
        return match strings.dict_end(start) {
            StringEnd::Recovered(end) => end,
            StringEnd::Closed(_) | StringEnd::Unclosed => start + 1,
        };
    }
    match strings.hex_string_end(start) {
        StringEnd::Closed(end) | StringEnd::Recovered(end) => end,
        StringEnd::Unclosed => strings.data().len(),
    }
}

/// Parse a single operator with its operands.
///
/// Returns the remaining input and the parsed operator.
///
/// Uses `SmallVec<Object, 6>` for the operand buffer to avoid heap
/// allocation for the common case (most PDF operators have 0-6 operands).
/// Only spills to the heap for rare operators with more than 6 operands.
fn parse_operator_with_operands<'a>(strings: &mut StringEnds<'_>, input: &'a [u8]) -> IResult<&'a [u8], Operator> {
    parse_operator(strings, input, false)
}

fn parse_operator<'a>(strings: &mut StringEnds<'_>, input: &'a [u8], strict: bool) -> IResult<&'a [u8], Operator> {
    let mut operands: SmallVec<Object, 6> = SmallVec::new();
    let mut remaining = input;

    loop {
        let (inp, _) = skip_ws(remaining)?;
        remaining = inp;

        if remaining.is_empty() {
            return Err(nom::Err::Error(nom::error::Error::new(
                remaining,
                nom::error::ErrorKind::Eof,
            )));
        }

        if is_operator_start(remaining[0]) {
            let (rest, op_name) = parse_operator_name(remaining)?;

            if strict && !strict_operands(op_name, &operands) {
                return Err(nom::Err::Error(nom::error::Error::new(
                    remaining,
                    nom::error::ErrorKind::Verify,
                )));
            }

            if op_name == "BI" {
                // Parse inline image: BI <dict entries> ID <binary data> EI ~keep
                return parse_inline_image(strings, rest);
            }

            let op = build_operator(op_name, operands);
            return Ok((rest, op));
        }

        let (inp, obj) = if strict {
            crate::parser::parse_strict_object(remaining)?
        } else if remaining.first() == Some(&b'<') && remaining.get(1) != Some(&b'<') {
            // A hex string with no `>` anywhere later fails to parse, as it always did; the shared record
            // answers every later such operand without reading the rest of the stream again. A record of no
            // `>` refuses the operand as parse_object would, without scanning the rest of the stream. ~keep
            match strings.hex_string_end_in(remaining, 0) {
                StringEnd::Closed(_) => parse_object(remaining)?,
                StringEnd::Recovered(_) | StringEnd::Unclosed => {
                    return Err(nom::Err::Error(nom::error::Error::new(
                        remaining,
                        nom::error::ErrorKind::Tag,
                    )));
                }
            }
        } else {
            parse_object(remaining)?
        };
        if operands.len() >= MAX_OPERANDS {
            operands.drain(..MAX_OPERANDS / 2);
        }
        operands.push(obj);
        #[cfg(test)]
        OPERAND_STACK_HIGH_WATER.set(OPERAND_STACK_HIGH_WATER.get().max(operands.len()));
        remaining = inp;
    }
}

// Strict visitors decide whether supported graphics operators invalidate their evidence.
pub(super) fn strict_operands(name: &str, operands: &[Object]) -> bool {
    let signature = match name {
        "q" | "Q" | "BT" | "ET" | "T*" | "EMC" | "h" | "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "n" => {
            ""
        }
        "W" | "W*" => "",
        "Tf" => "an",
        "Tr" => "r",
        "Tj" | "'" => "s",
        "TJ" => "t",
        "\"" => "nns",
        "Td" | "TD" | "m" | "l" => "nn",
        "Tm" | "cm" | "c" => "nnnnnn",
        "v" | "y" | "re" | "k" | "K" => "nnnn",
        "rg" | "RG" => "nnn",
        "Tc" | "Tw" | "Tz" | "TL" | "Ts" | "w" | "M" | "i" | "g" | "G" => "n",
        "j" | "J" => "i",
        "d" => "dn",
        "gs" | "Do" | "BMC" | "ri" => "a",
        "BDC" => "ap",
        _ => return false,
    };
    operands.len() == signature.len()
        && signature.bytes().zip(operands).all(|(kind, object)| match kind {
            b'n' => probe_number(object),
            b'i' => matches!(object.as_integer(), Some(0..=2)),
            b'r' => matches!(object.as_integer(), Some(0..=7)),
            b'a' => object.as_name().is_some(),
            b's' => matches!(object, Object::String(_)),
            b'p' => matches!(object, Object::Name(_) | Object::Dictionary(_)),
            b'd' => object.as_array().is_some_and(|values| values.iter().all(probe_number)),
            b't' => object.as_array().is_some_and(|values| {
                values
                    .iter()
                    .all(|value| matches!(value, Object::String(_)) || probe_number(value))
            }),
            _ => false,
        })
}

fn probe_number(object: &Object) -> bool {
    object.as_integer().is_some() || object.as_real().is_some_and(|value| (value as f32).is_finite())
}

/// Check if a byte could start an operator name.
///
/// Operators start with alphabetic characters or special characters like ' or "
pub(super) fn is_operator_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'\'' || byte == b'"' || byte == b'*'
}

/// Parse an operator name from the input.
///
/// Operator names are typically 1-3 letter alphabetic sequences, but can include:
/// - Single quote (') for the Quote operator
/// - Double quote (") for the DoubleQuote operator
/// - Star (*) for T* operator
pub(super) fn parse_operator_name(input: &[u8]) -> IResult<&[u8], &str> {
    let (input, name_bytes) =
        take_while1(|c: u8| c.is_ascii_alphanumeric() || c == b'\'' || c == b'"' || c == b'*').parse(input)?;

    let name = std::str::from_utf8(name_bytes)
        .map_err(|_| nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Char)))?;

    Ok((input, name))
}

/// Operand counts of the operators whose operands are read by index.
///
/// An operator listed here is defined by its **last** `n` operands, so a
/// surplus operand left behind by an unknown operator ahead of it cannot shift
/// what the operator reads (xberg-io/xberg#3383). Variable-operand operators
/// (`sc`, `SC`, `scn`, `SCN`) are deliberately absent.
pub(super) fn fixed_arity(name: &str) -> Option<usize> {
    Some(match name {
        "cm" | "c" | "Tm" => 6,
        "re" | "v" | "y" | "k" | "K" => 4,
        "rg" | "RG" => 3,
        "m" | "l" | "Td" | "TD" | "Tf" | "d" | "BDC" | "DP" => 2,
        "w" | "J" | "j" | "M" | "i" | "Tc" | "Tw" | "Tz" | "TL" | "Ts" | "Tr" | "g" | "G" | "gs" | "ri" | "cs"
        | "CS" | "sh" | "BMC" | "MP" => 1,
        _ => return None,
    })
}

/// Build an operator from its name and operands.
///
/// This function converts the raw operator name and operands into a strongly-typed
/// Operator enum variant. It handles type conversions and validates operand counts.
///
/// Accepts `SmallVec<Object, 6>` to avoid heap allocation for the common case
/// (most PDF operators have 0-6 operands). The operands are consumed and dropped
/// after extraction.
fn build_operator(name: &str, mut operands: SmallVec<Object, 6>) -> Operator {
    // Trim to the operator's own operands before any builder reads them by
    // index. A shorter operand list is left alone so a truncated operator
    // keeps its existing defaults. ~keep
    let first_seen = match fixed_arity(name) {
        Some(arity) if operands.len() > arity => operands.len() - arity,
        _ => 0,
    };
    if let Some(op) = build_from_operands(name, &mut operands[first_seen..]) {
        return op;
    }
    if let Some(op) = build_marked_content_operator(name, &mut operands[first_seen..]) {
        return op;
    }

    // Unknown operator — convert SmallVec to Vec for the boxed storage.
    // This path is rare (only for unrecognized operators), so the
    // conversion cost is negligible. A `re` that could not be built keeps only
    // its own operands. ~keep
    let mut operands = operands.into_vec();
    if name == "re" {
        operands.drain(..first_seen);
    }
    Operator::Other {
        name: name.to_string(),
        operands: Box::new(operands),
    }
}

type InlineImageData<'a> = (HashMap<String, Object>, &'a [u8]);

/// Parse an inline image sequence (`BI ... ID <data> EI`, ISO 32000-1:2008 §8.9.7).
fn parse_inline_image<'a>(strings: &mut StringEnds<'_>, input: &'a [u8]) -> IResult<&'a [u8], Operator> {
    let (remaining, (dict, data)) = inline_image_extent(strings, input)?;
    Ok((
        remaining,
        Operator::InlineImage {
            dict: Box::new(dict),
            data: data.to_vec(),
        },
    ))
}

/// Reads an inline image from just past `BI`: its dictionary, its data, and the input after `EI`.
///
/// The data may spell `EI` itself, so a length the dictionary states or determines is used when an
/// `EI` follows it. Otherwise the data ends at the first white space followed by `EI`.
///
/// The dictionary is read from at most [`MAX_INLINE_IMAGE_DICTIONARY_BYTES`] bytes after `BI`: a valid inline
/// image dictionary is a few hundred bytes (a 256-colour CMYK palette in hex is about 2,100), while a broken
/// dictionary such as `/X <` with no `>` would otherwise make the object parser scan the rest of the stream
/// once per broken image.
fn inline_image_extent<'a>(strings: &mut StringEnds<'_>, input: &'a [u8]) -> IResult<&'a [u8], InlineImageData<'a>> {
    let dict_end = input.len().min(MAX_INLINE_IMAGE_DICTIONARY_BYTES);
    let mut dict = HashMap::new();
    let mut pos = 0usize;

    loop {
        let (inp, _) = multispace0.parse(&input[pos..dict_end])?;
        pos = dict_end - inp.len();

        if pos == dict_end {
            return Err(nom::Err::Error(nom::error::Error::new(
                &input[pos..],
                nom::error::ErrorKind::Eof,
            )));
        }

        let remaining = &input[pos..dict_end];
        if remaining.len() >= 2
            && &remaining[0..2] == b"ID"
            && (remaining.len() == 2 || remaining.len() > 2 && is_whitespace(remaining[2]))
        {
            pos += 2;
            break;
        }

        let (inp, key_obj) = parse_inline_image_object(strings, input, pos, dict_end)?;
        pos = dict_end - inp.len();

        let (inp, _) = multispace0.parse(&input[pos..dict_end])?;
        pos = dict_end - inp.len();

        let (inp, value_obj) = parse_inline_image_object(strings, input, pos, dict_end)?;
        pos = dict_end - inp.len();

        if let Some(key_str) = key_obj.as_name() {
            dict.insert(key_str.to_string(), value_obj);
        }
    }

    let mut remaining = &input[pos..];

    // The run of white space (Table 1) after `ID`. §8.9.7 makes only one byte of it the delimiter unless the
    // data is ASCII-encoded; the rest are sample bytes when a length says so. ~keep
    let run = remaining.iter().take_while(|&&b| is_whitespace(b)).count();

    if let Some(length) = inline_image_length(&dict) {
        let one = if remaining.starts_with(b"\r\n") { 2 } else { 1 };
        // `token` is the first byte at or after a candidate's end that is not white space. The ends
        // only grow over `0..=run`, so it is found once per white-space run, not once per candidate. ~keep
        let mut token = 0;
        for (order, start) in std::iter::once(one).chain(0..=run).enumerate() {
            if start > run {
                continue;
            }
            let Some(end) = start.checked_add(length).filter(|&end| end <= remaining.len()) else {
                continue;
            };
            // The first two candidates are not in increasing order. ~keep
            if order < 2 || token < end {
                token = end + remaining[end..].iter().take_while(|&&b| is_whitespace(b)).count();
            }
            if let Some(after) = strip_ei(&remaining[token..]) {
                let data = &remaining[start..end];
                if let Some((encoded, after)) = ei_after_end_of_data(&dict, data, &remaining[start..]) {
                    return Ok((after, (dict, encoded)));
                }
                return Ok((after, (dict, data)));
            }
        }
    }

    // Without a usable length, a leading NUL or form feed is the delimiter itself; otherwise the
    // text white space is skipped. ~keep
    let skip = if matches!(remaining.first(), Some(b'\x00' | b'\x0C')) {
        1
    } else {
        remaining
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            .count()
    };
    remaining = &remaining[skip..];
    // Each `BI` with no `EI` after it would read the rest of the stream again. ~keep
    if strings.has_no_ei(remaining) {
        return Err(nom::Err::Error(nom::error::Error::new(
            remaining,
            nom::error::ErrorKind::Tag,
        )));
    }
    let (_, ei_pos) = find_ei_operator(remaining).inspect_err(|_| strings.record_no_ei(remaining))?;
    Ok((&remaining[ei_pos + 3..], (dict, &remaining[..ei_pos])))
}

/// Bound on the bytes inflated to find where the Flate data of an inline image ends.
const MAX_INLINE_IMAGE_PROBE_BYTES: usize = 4 * 1024 * 1024;

/// The data and the input after `EI` when the first filter's own end-of-data comes before the end `/L` claims
/// and `EI` follows it: a `/L` that is too large reaches a later `EI` and swallows the operators in between.
/// `input` starts at the data. `None` keeps the declared length.
fn ei_after_end_of_data<'a>(
    dict: &HashMap<String, Object>,
    data: &[u8],
    input: &'a [u8],
) -> Option<(&'a [u8], &'a [u8])> {
    let filter = match dict.get("F").or_else(|| dict.get("Filter"))? {
        Object::Name(name) => name.as_str(),
        Object::Array(filters) => filters.first()?.as_name()?,
        _ => return None,
    };
    let end = match filter {
        "AHx" | "ASCIIHexDecode" => memchr::memchr(b'>', data)? + 1,
        "A85" | "ASCII85Decode" => memchr::memmem::find(data, b"~>")? + 2,
        "Fl" | "FlateDecode" => zlib_stream_length(data)?,
        _ => return None,
    };
    if data[end..].iter().all(|&b| is_whitespace(b)) {
        return None;
    }
    let space = input[end..].iter().take_while(|&&b| is_whitespace(b)).count();
    let after = strip_ei(&input[end + space..])?;
    Some((&input[..end], after))
}

/// How many bytes of `data` the zlib stream at its start takes. `None` when it does not end within them, or
/// inflates past [`MAX_INLINE_IMAGE_PROBE_BYTES`].
fn zlib_stream_length(data: &[u8]) -> Option<usize> {
    let mut inflater = flate2::Decompress::new(true);
    let mut sink = [0u8; 8 * 1024];
    loop {
        let before = (inflater.total_in(), inflater.total_out());
        let input = &data[usize::try_from(before.0).ok()?..];
        let status = inflater
            .decompress(input, &mut sink, flate2::FlushDecompress::None)
            .ok()?;
        if status == flate2::Status::StreamEnd {
            return usize::try_from(inflater.total_in()).ok();
        }
        let stalled = before == (inflater.total_in(), inflater.total_out());
        if stalled || inflater.total_out() > MAX_INLINE_IMAGE_PROBE_BYTES as u64 {
            return None;
        }
    }
}

/// What follows the `EI` operator that `input` starts with, or `None` when it starts with none.
fn strip_ei(input: &[u8]) -> Option<&[u8]> {
    let after = input.strip_prefix(b"EI")?;
    after
        .first()
        .is_none_or(|&b| is_whitespace_or_delimiter(b))
        .then_some(after)
}

/// The byte length of an inline image's data: the size of unfiltered samples when the dictionary
/// determines it, else `/L` or `/Length` (ISO 32000-2). A `/L` that contradicts the sample size is
/// wrong and could reach the `EI` of a later image. `None` for filtered data without `/L`.
fn inline_image_length(dict: &HashMap<String, Object>) -> Option<usize> {
    unfiltered_sample_size(dict).or_else(|| {
        let length = dict.get("L").or_else(|| dict.get("Length"))?.as_integer()?;
        usize::try_from(length).ok()
    })
}

/// The size of an unfiltered inline image's samples (§8.9.5.2). `None` for filtered data, and for a
/// colour space name that may refer to the page resources, which hold its component count.
fn unfiltered_sample_size(dict: &HashMap<String, Object>) -> Option<usize> {
    let get = |short: &str, long: &str| dict.get(short).or_else(|| dict.get(long));
    let integer = |short, long| get(short, long).and_then(Object::as_integer);

    match get("F", "Filter") {
        None | Some(Object::Null) => {}
        Some(Object::Array(filters)) if filters.is_empty() => {}
        Some(_) => return None,
    }

    let (components, bits) = if matches!(get("IM", "ImageMask"), Some(Object::Boolean(true))) {
        (1, 1)
    } else {
        let components = match get("CS", "ColorSpace")? {
            Object::Name(name) => match name.as_str() {
                "G" | "DeviceGray" => 1,
                "RGB" | "DeviceRGB" => 3,
                "CMYK" | "DeviceCMYK" => 4,
                _ => return None,
            },
            Object::Array(space) if matches!(space.first().and_then(Object::as_name), Some("I" | "Indexed")) => 1,
            _ => return None,
        };
        (components, integer("BPC", "BitsPerComponent")?)
    };
    let width = usize::try_from(integer("W", "Width")?).ok()?;
    let height = usize::try_from(integer("H", "Height")?).ok()?;
    let row_bits = width
        .checked_mul(usize::try_from(bits).ok()?)?
        .checked_mul(components)?;
    row_bits.div_ceil(8).checked_mul(height)
}

/// Parses one key or value of an inline image dictionary within `input[pos..dict_end]`. A single `<` that
/// never closes is refused from the shared string record, so a run of broken dictionaries does not read the
/// rest of the stream once each.
fn parse_inline_image_object<'a>(
    strings: &mut StringEnds<'_>,
    input: &'a [u8],
    pos: usize,
    dict_end: usize,
) -> IResult<&'a [u8], Object> {
    let remaining = &input[pos..dict_end];
    if remaining.first() == Some(&b'<') && remaining.get(1) != Some(&b'<') {
        match strings.hex_string_end_in(&input[pos..], 0) {
            StringEnd::Closed(end) if end <= remaining.len() => {}
            StringEnd::Closed(_) | StringEnd::Recovered(_) | StringEnd::Unclosed => {
                return Err(nom::Err::Error(nom::error::Error::new(
                    remaining,
                    nom::error::ErrorKind::Tag,
                )));
            }
        }
    }
    parse_object(remaining)
}

/// Find the EI operator in the input, which must be preceded by whitespace.
/// Returns the position of the whitespace before EI.
fn find_ei_operator(input: &[u8]) -> IResult<&[u8], usize> {
    for i in 0..input.len().saturating_sub(2) {
        if is_whitespace(input[i])
            && input.len() > i + 2
            && &input[i + 1..i + 3] == b"EI"
            && (input.len() == i + 3 || is_whitespace_or_delimiter(input[i + 3]))
        {
            count_scan_steps(i + 1);
            return Ok((input, i));
        }
    }

    count_scan_steps(input.len());
    Err(nom::Err::Error(nom::error::Error::new(
        input,
        nom::error::ErrorKind::Tag,
    )))
}

/// Check if a byte is whitespace (null, tab, LF, FF, CR, space — PDF spec Table 1).
fn is_whitespace(byte: u8) -> bool {
    matches!(byte, b'\x00' | b'\t' | b'\r' | b'\n' | b'\x0C' | b' ')
}

/// Check if a byte is whitespace or a PDF delimiter.
fn is_whitespace_or_delimiter(byte: u8) -> bool {
    is_whitespace(byte)
        || matches!(
            byte,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

// ── Nom-based operand skippers (test-only, superseded by raw variants) ───── ~keep

#[cfg(test)]
fn skip_operand_token(input: &[u8]) -> IResult<&[u8], ()> {
    if input.is_empty() {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Eof,
        )));
    }

    match input[0] {
        b'0'..=b'9' | b'.' | b'+' | b'-' => skip_number(input),
        b'(' => skip_literal_string(input),
        b'<' if input.len() > 1 && input[1] == b'<' => skip_dict(input),
        b'<' => skip_hex_string(input),
        b'/' => skip_name(input),
        b'[' => skip_array(input),
        _ => Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Char,
        ))),
    }
}

#[cfg(test)]
fn skip_number(input: &[u8]) -> IResult<&[u8], ()> {
    let mut i = 0;
    if i < input.len() && (input[i] == b'+' || input[i] == b'-') {
        i += 1;
    }
    let start = i;
    let mut has_dot = false;
    while i < input.len() {
        if input[i].is_ascii_digit() {
            i += 1;
        } else if input[i] == b'.' && !has_dot {
            has_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if i == start {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Digit,
        )));
    }
    Ok((&input[i..], ()))
}

#[cfg(test)]
fn skip_literal_string(input: &[u8]) -> IResult<&[u8], ()> {
    let mut i = 1;
    let mut depth: u32 = 1;
    while i < input.len() && depth > 0 {
        match input[i] {
            b'\\' if i + 1 < input.len() => i += 2,
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    if depth != 0 {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Char,
        )));
    }
    Ok((&input[i..], ()))
}

#[cfg(test)]
fn skip_hex_string(input: &[u8]) -> IResult<&[u8], ()> {
    let mut i = 1;
    while i < input.len() {
        if input[i] == b'>' {
            return Ok((&input[i + 1..], ()));
        }
        i += 1;
    }
    Err(nom::Err::Error(nom::error::Error::new(
        input,
        nom::error::ErrorKind::Char,
    )))
}

#[cfg(test)]
fn skip_name(input: &[u8]) -> IResult<&[u8], ()> {
    let mut i = 1;
    while i < input.len() && !is_whitespace_or_delimiter(input[i]) {
        i += 1;
    }
    Ok((&input[i..], ()))
}

#[cfg(test)]
fn skip_array(input: &[u8]) -> IResult<&[u8], ()> {
    let mut i = 1;
    let mut depth: u32 = 1;
    while i < input.len() && depth > 0 {
        match input[i] {
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                i += 1;
            }
            b'(' => {
                i += 1;
                let mut str_depth: u32 = 1;
                while i < input.len() && str_depth > 0 {
                    match input[i] {
                        b'\\' if i + 1 < input.len() => i += 2,
                        b'(' => {
                            str_depth += 1;
                            i += 1;
                        }
                        b')' => {
                            str_depth -= 1;
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'<' if i + 1 < input.len() && input[i + 1] == b'<' => {
                i += 2;
                let mut dict_depth: u32 = 1;
                while i + 1 < input.len() && dict_depth > 0 {
                    if input[i] == b'<' && input[i + 1] == b'<' {
                        dict_depth += 1;
                        i += 2;
                    } else if input[i] == b'>' && input[i + 1] == b'>' {
                        dict_depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            b'<' => {
                i += 1;
                while i < input.len() && input[i] != b'>' {
                    i += 1;
                }
                if i < input.len() {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    if depth != 0 {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Char,
        )));
    }
    Ok((&input[i..], ()))
}

#[cfg(test)]
fn skip_dict(input: &[u8]) -> IResult<&[u8], ()> {
    let mut i = 2;
    let mut depth: u32 = 1;
    while i < input.len() && depth > 0 {
        if i + 1 < input.len() && input[i] == b'<' && input[i + 1] == b'<' {
            depth += 1;
            i += 2;
        } else if i + 1 < input.len() && input[i] == b'>' && input[i + 1] == b'>' {
            depth -= 1;
            i += 2;
        } else if input[i] == b'(' {
            i += 1;
            let mut str_depth: u32 = 1;
            while i < input.len() && str_depth > 0 {
                match input[i] {
                    b'\\' if i + 1 < input.len() => i += 2,
                    b'(' => {
                        str_depth += 1;
                        i += 1;
                    }
                    b')' => {
                        str_depth -= 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
        } else if input[i] == b'<' {
            i += 1;
            while i < input.len() && input[i] != b'>' {
                i += 1;
            }
            if i < input.len() {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    if depth != 0 {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Char,
        )));
    }
    Ok((&input[i..], ()))
}

// ── Byte-level graphics region scanner ─────────────────────────────────────
//
// Replaces the nom-based operand loop in parse_content_stream_text_only with
// raw index arithmetic. >80% of bytes in graphics-heavy streams are digits,
// dots, and whitespace for path coordinates — a tight match loop processes
// these at near-memcpy speed vs per-operand nom IResult dispatch. ~keep

/// Result of scanning a graphics region (outside BT/ET).
enum ScanResult<'a> {
    /// All data consumed, no more operators.
    EndOfData,
    /// Found a BT operator; `rest` points past "BT".
    FoundBT { rest: &'a [u8] },
    /// Found an inline image (BI); `rest` points past "BI".
    InlineImage { rest: &'a [u8] },
    /// Found a non-skippable operator; caller should backtrack to
    /// `operand_start` for full parsing. `after_op` points past the operator
    /// name (used as fallback if full parse fails).
    NeedFullParse {
        operand_start: &'a [u8],
        after_op: &'a [u8],
    },
    /// Found a non-skippable operator (BT/BI/Do/etc.) inside a deferred q/cm
    /// block. `deferred_start` points to the first deferred `q` so the caller
    /// can full-parse the q/cm/Q sequence to preserve CTM. `trigger_start`
    /// points to the operand_start of the triggering operator so the caller
    /// resumes scanning there (the next scan_graphics_region call will
    /// immediately return the trigger via FoundBT / InlineImage / NeedFullParse).
    DeferredThenText {
        deferred_start: &'a [u8],
        trigger_start: &'a [u8],
    },
    /// A simple no-operand operator that can be emitted directly without
    /// nom parsing. Used for unmatched Q (RestoreGraphicsState) to avoid
    /// expensive full-parse fallback.
    SimpleOp { op: Operator, rest: &'a [u8] },
    /// Too many consecutive errors; remaining data is likely junk.
    TooManyErrors { remaining: &'a [u8] },
}

/// Parse N float operands from a raw byte slice.
/// Returns a fixed-size array. Returns None if not enough parseable numbers.
#[inline]
/// Reads a fixed-arity operator's operands from the trailing tokens.
///
/// A fixed-arity operator is defined by its **last** `N` operands, which is
/// what other readers apply (poppler's `Gfx::execOp`). Content streams carry
/// leaked operands ahead of an operator — pdfTeX emits `bcolor [0]` and
/// `pagesize width 597.5pt height 845pt`, and the unknown operator is skipped
/// while its operand stays on the stack. Reading from the front would then
/// shift every element (`[0] 1 0 0 1 -72 -779 cm` -> a=1, b=1, ..., f=-72) or
/// reject the operator outright, and a page translated by such a `cm` extracts
/// empty (xberg-io/xberg#3383).
fn parse_floats<const N: usize>(data: &[u8]) -> Option<[f32; N]> {
    // A non-ASCII byte anywhere can make the slice invalid UTF-8, which rejects all of it. ~keep
    if !data.is_ascii() {
        std::str::from_utf8(data).ok()?;
    }
    let mut tokens = data.rsplit(u8::is_ascii_whitespace).filter(|token| !token.is_empty());
    let mut result = [0.0f32; N];
    for val in result.iter_mut().rev() {
        *val = parse_number_bytes(tokens.next()?)?;
    }
    Some(result)
}

/// One number token, with exactly the answer `str::parse::<f32>` gives, without the UTF-8 check
/// and the general float grammar for the PDF form (ISO 32000-1 §7.3.3: sign, digits, point).
///
/// Ported from pdf_oxide (#2282). A mantissa of at most 24 bits over a power of ten up to 1e10
/// is exact in both operands, so one `f32` division rounds once. Anything longer, or not in the
/// PDF form (exponent, `inf`, stray bytes), goes to `str::parse`.
fn parse_number_bytes(token: &[u8]) -> Option<f32> {
    const POW10: [f32; 11] = [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10];
    let slow = || std::str::from_utf8(token).ok()?.parse::<f32>().ok();
    let (negative, body) = match token.first() {
        Some(b'-') => (true, &token[1..]),
        Some(b'+') => (false, &token[1..]),
        _ => (false, token),
    };
    let mut mantissa: u32 = 0;
    let mut digits = 0usize;
    let mut fraction = 0usize;
    let mut seen_point = false;
    for &byte in body {
        match byte {
            b'0'..=b'9' => {
                mantissa = mantissa * 10 + u32::from(byte - b'0');
                if mantissa > (1 << 24) {
                    return slow();
                }
                digits += 1;
                fraction += usize::from(seen_point);
            }
            b'.' if !seen_point => seen_point = true,
            _ => return slow(),
        }
    }
    if digits == 0 || fraction >= POW10.len() {
        return slow();
    }
    let value = mantissa as f32 / POW10[fraction];
    Some(if negative { -value } else { value })
}

/// Parse 6 float operands from a raw byte slice (for inline `cm` parsing).
/// Returns None if the slice doesn't contain exactly 6 parseable numbers.
#[inline]
fn parse_six_floats(data: &[u8]) -> Option<(f32, f32, f32, f32, f32, f32)> {
    let f = parse_floats::<6>(data)?;
    Some((f[0], f[1], f[2], f[3], f[4], f[5]))
}

/// Byte-level check for pure graphics operators that can be skipped during
/// text-only extraction. Equivalent to [`is_skippable_graphics_op`] but
/// operates on raw `&[u8]` without UTF-8 conversion.
///
/// Includes the colour operators (rg/RG/g/G/k/K/cs/CS/sc/SC/scn/SCN):
/// skipping them here is only sound when the caller also guarantees a
/// matching `Q` will revert any colour change before it can reach a `BT`
/// (the `deferred_depth > 0` block in `scan_graphics_region`). Do not use
/// this predicate to decide skippability outside a deferred q/Q scope -
/// see [`is_color_op_bytes`] for that case.
fn is_skippable_graphics_op_bytes(op: &[u8]) -> bool {
    matches!(
        op,
        b"m" | b"l"
            | b"c"
            | b"v"
            | b"y"
            | b"h"
            | b"re"
            | b"S"
            | b"s"
            | b"f"
            | b"F"
            | b"f*"
            | b"B"
            | b"B*"
            | b"b"
            | b"b*"
            | b"n"
            | b"W"
            | b"W*"
            | b"w"
            | b"J"
            | b"j"
            | b"M"
            | b"d"
            | b"i"
            | b"ri"
            | b"sh"
            | b"rg"
            | b"RG"
            | b"g"
            | b"G"
            | b"k"
            | b"K"
            | b"cs"
            | b"CS"
            | b"sc"
            | b"SC"
            | b"scn"
            | b"SCN"
    )
}

/// Byte-level check for operators that set persistent fill/stroke colour
/// state (rg/RG/g/G/k/K/cs/CS/sc/SC/scn/SCN).
///
/// Used at the *top level* of `scan_graphics_region` (deferred_depth == 0,
/// i.e. no enclosing unmatched `q`). Unlike pure path/paint/clip operators,
/// a colour change here is not reverted by anything before the next `BT` -
/// per ISO 32000-1:2008 SS8.4 the graphics state (including colour) persists
/// across BT/ET boundaries. Discarding it as "skippable" left GraphicsState
/// stuck at its default black whenever a document set fill colour before
/// opening the text object (a common pattern: BDC, colour, BT, Tf, Tm, Tj),
/// so text that should render in colour was extracted as black even though
/// the identical scn issued *inside* an already-open BT worked correctly.
fn is_color_op_bytes(op: &[u8]) -> bool {
    matches!(
        op,
        b"rg" | b"RG" | b"g" | b"G" | b"k" | b"K" | b"cs" | b"CS" | b"sc" | b"SC" | b"scn" | b"SCN"
    )
}

// ── Raw index-returning skip functions ─────────────────────────────────────
//
// Same logic as the nom-based skip_*() functions above, but return a new
// index position instead of IResult. On malformed input, Option variants
// return None so the caller can skip one byte (matching current error
// recovery). ~keep

fn skip_literal_string_raw(data: &[u8], i: usize) -> Option<usize> {
    match literal_string_end(data, i) {
        StringEnd::Closed(end) | StringEnd::Recovered(end) => Some(end),
        StringEnd::Unclosed => None,
    }
}

#[inline]
fn skip_name_raw(data: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < data.len() && !is_whitespace_or_delimiter(data[i]) {
        i += 1;
    }
    i
}

fn skip_array_raw(data: &[u8], i: usize) -> Option<usize> {
    match array_end(data, i) {
        StringEnd::Closed(end) | StringEnd::Recovered(end) => Some(end),
        StringEnd::Unclosed => None,
    }
}

/// Where the array that opens at `data[i]` ends: `Closed` after its `]`, `Recovered` at the stop line of a string
/// in it that never closes, `Unclosed` when the data ends first.
fn array_end(data: &[u8], i: usize) -> StringEnd {
    array_end_in(&mut StringEnds::new(data), data, i)
}

/// [`array_end`] for a scanner that keeps one [`StringEnds`] for its stream; `data` is a tail of that stream.
fn array_end_in(strings: &mut StringEnds<'_>, data: &[u8], i: usize) -> StringEnd {
    if strings.is_unclosed_array(&data[i..]) {
        return StringEnd::Unclosed;
    }
    let mut pos = i + 1;
    // The `[` inside this array that are still open.
    let mut nested = Vec::new();
    let mut closed = false;
    while pos < data.len() && !closed {
        match data[pos] {
            b'[' => {
                nested.push(pos);
                pos += 1;
            }
            b']' => {
                closed = nested.pop().is_none();
                pos += 1;
            }
            b'%' => pos = skip_comment(data, pos),
            b'(' => match strings.end_in(data, pos) {
                StringEnd::Closed(end) => pos = end,
                StringEnd::Recovered(end) => {
                    count_scan_steps(end - i);
                    return StringEnd::Recovered(end);
                }
                StringEnd::Unclosed => pos = data.len(),
            },
            b'<' if pos + 1 < data.len() && data[pos + 1] == b'<' => {
                pos += 2;
                let mut dict_depth: u32 = 1;
                while pos + 1 < data.len() && dict_depth > 0 {
                    if data[pos] == b'<' && data[pos + 1] == b'<' {
                        dict_depth += 1;
                        pos += 2;
                    } else if data[pos] == b'>' && data[pos + 1] == b'>' {
                        dict_depth -= 1;
                        pos += 2;
                    } else {
                        pos += 1;
                    }
                }
            }
            b'<' => {
                pos += 1;
                while pos < data.len() && data[pos] != b'>' {
                    pos += 1;
                }
                if pos < data.len() {
                    pos += 1;
                }
            }
            _ => pos += 1,
        }
    }
    count_scan_steps(pos - i);
    if closed {
        StringEnd::Closed(pos)
    } else {
        // A later scan from one of these `[` reads the same bytes to the same end. ~keep
        strings.record_unclosed_arrays(data, std::iter::once(i).chain(nested));
        StringEnd::Unclosed
    }
}

/// Moves a byte scanner past the string, array, dictionary or hex string that opens at `*i` and ends as `end`
/// says. When an object that never closes ends at a stop line, the operands before the object belong to no
/// operator, so they are dropped; after a closed object they stay (a following `"` needs its numbers). ~keep
fn skip_scanned_object(end: StringEnd, i: &mut usize, operand_start: &mut usize, consecutive_errors: &mut usize) {
    match end {
        StringEnd::Closed(end) => {
            *i = end;
            *consecutive_errors = 0;
        }
        StringEnd::Recovered(end) => {
            *i = end;
            *operand_start = end;
            *consecutive_errors = 0;
        }
        StringEnd::Unclosed => {
            *i += 1;
            *consecutive_errors += 1;
        }
    }
}

// ── Fast BT/ET block parser ────────────────────────────────────────────
//
// Hand-written byte-level parser for operators inside text blocks.
// Avoids the nom tokenizer overhead (~3-5x faster than parse_operator_with_operands)
// by parsing numbers inline, skipping indirect-reference lookahead, and matching
// operator names as raw bytes. ~keep

/// Operand type for the fast parser's operand stack.
/// Uses `f32` for numbers and `Vec<u8>` for strings to avoid full Object creation.
enum FastOperand {
    Number(f32),
    /// Raw string bytes (already decoded from literal or hex encoding)
    StringBytes(Vec<u8>),
    /// Name string (without leading `/`)
    Name(String),
    /// Array of TextElements (for TJ operator)
    TextArray(Vec<TextElement>),
}

/// Parse a float directly from bytes. Returns (value, bytes_consumed).
#[inline]
fn parse_float_fast(data: &[u8]) -> Option<(f32, usize)> {
    let mut i = 0;
    let negative = if i < data.len() && (data[i] == b'-' || data[i] == b'+') {
        let neg = data[i] == b'-';
        i += 1;
        neg
    } else {
        false
    };

    let start = i;
    let mut int_part: f64 = 0.0;
    while i < data.len() && data[i].is_ascii_digit() {
        int_part = int_part * 10.0 + (data[i] - b'0') as f64;
        i += 1;
    }

    let mut frac_part: f64 = 0.0;
    let mut frac_scale: f64 = 1.0;
    if i < data.len() && data[i] == b'.' {
        i += 1;
        while i < data.len() && data[i].is_ascii_digit() {
            frac_part = frac_part * 10.0 + (data[i] - b'0') as f64;
            frac_scale *= 10.0;
            i += 1;
        }
    }

    if i == start {
        return None;
    }

    let value = int_part + frac_part / frac_scale;
    let value = if negative { -value } else { value };
    Some((value as f32, i))
}

/// Parse a literal string `(...)` from bytes. Returns (decoded_bytes, position_after_close_paren).
#[inline]
fn parse_literal_string_fast(data: &[u8], start: usize) -> Option<(Vec<u8>, usize)> {
    let mut i = start + 1;
    let mut depth: u32 = 1;

    // Fast path: scan for simple strings without escapes or nested parens.
    // Most PDF strings are simple ASCII text like "(Hello)" or single chars like "(A)". ~keep
    let scan_start = i;
    while i < data.len() {
        match data[i] {
            b')' => {
                return Some((data[scan_start..i].to_vec(), i + 1));
            }
            b'\\' | b'(' => break,
            _ => i += 1,
        }
    }

    i = scan_start;
    let mut result = Vec::new();
    while i < data.len() && depth > 0 {
        match data[i] {
            b'\\' if i + 1 < data.len() => {
                i = parse_string_escape(data, i, &mut result);
            }
            b'(' => {
                depth += 1;
                result.push(b'(');
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth > 0 {
                    result.push(b')');
                }
                i += 1;
            }
            _ => {
                result.push(data[i]);
                i += 1;
            }
        }
    }
    if depth == 0 { Some((result, i)) } else { None }
}

/// Parses one backslash escape sequence in a literal string, starting at the
/// backslash position `i` (with `i + 1 < data.len()` guaranteed by the
/// caller). Pushes the decoded byte(s) — zero for line-continuation escapes —
/// into `result` and returns the index just past the escape. Pure code
/// motion out of `parse_literal_string_fast`'s main scan loop. ~keep
fn parse_string_escape(data: &[u8], i: usize, result: &mut Vec<u8>) -> usize {
    match data[i + 1] {
        b'n' => {
            result.push(b'\n');
            i + 2
        }
        b'r' => {
            result.push(b'\r');
            i + 2
        }
        b't' => {
            result.push(b'\t');
            i + 2
        }
        b'b' => {
            result.push(0x08);
            i + 2
        }
        b'f' => {
            result.push(0x0C);
            i + 2
        }
        b'(' => {
            result.push(b'(');
            i + 2
        }
        b')' => {
            result.push(b')');
            i + 2
        }
        b'\\' => {
            result.push(b'\\');
            i + 2
        }
        b'0'..=b'7' => {
            let (byte, j) = parse_octal_escape(data, i + 1);
            result.push(byte);
            j
        }
        b'\r' => {
            let mut i = i + 2;
            if i < data.len() && data[i] == b'\n' {
                i += 1;
            }
            i
        }
        b'\n' => i + 2,
        _ => {
            result.push(data[i + 1]);
            i + 2
        }
    }
}

/// Parses a `\ddd` octal escape (1-3 octal digits) starting at
/// `first_digit_at` in a literal-string escape sequence, returning the
/// decoded byte and the index just past the digits consumed. Pure code
/// motion out of `parse_literal_string_fast`'s escape handling. ~keep
fn parse_octal_escape(data: &[u8], first_digit_at: usize) -> (u8, usize) {
    let mut octal: u32 = (data[first_digit_at] - b'0') as u32;
    let mut j = first_digit_at + 1;
    for _ in 0..2 {
        if j < data.len() && (b'0'..=b'7').contains(&data[j]) {
            octal = octal * 8 + (data[j] - b'0') as u32;
            j += 1;
        } else {
            break;
        }
    }
    ((octal & 0xFF) as u8, j)
}

/// Parse a hex string `<...>` from bytes. Returns (decoded_bytes, position_after_close_angle).
#[inline]
fn parse_hex_string_fast(data: &[u8], start: usize) -> Option<(Vec<u8>, usize)> {
    let mut i = start + 1;
    let mut result = Vec::new();
    let mut high_nibble: Option<u8> = None;
    while i < data.len() {
        let b = data[i];
        if b == b'>' {
            // If odd number of hex digits, append 0 to make final byte ~keep
            if let Some(h) = high_nibble {
                result.push(h << 4);
            }
            return Some((result, i + 1));
        }
        if let Some(nibble) = hex_nibble(b) {
            match high_nibble {
                None => high_nibble = Some(nibble),
                Some(h) => {
                    result.push((h << 4) | nibble);
                    high_nibble = None;
                }
            }
        }
        i += 1;
    }
    None
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parse a TJ array `[...]` from bytes. Returns (elements, position_after_close_bracket).
fn parse_tj_array_fast(data: &[u8], start: usize) -> Option<(Vec<TextElement>, usize)> {
    let mut i = start + 1;
    let mut elements = Vec::new();
    loop {
        while i < data.len() && is_whitespace(data[i]) {
            i += 1;
        }
        if i >= data.len() {
            return None;
        }

        match data[i] {
            b']' => return Some((elements, i + 1)),
            b'%' => i = skip_comment(data, i),
            b'(' => {
                if let Some((bytes, end)) = parse_literal_string_fast(data, i) {
                    elements.push(TextElement::String(bytes));
                    i = end;
                } else {
                    return None;
                }
            }
            b'<' => {
                if let Some((bytes, end)) = parse_hex_string_fast(data, i) {
                    elements.push(TextElement::String(bytes));
                    i = end;
                } else {
                    return None;
                }
            }
            b'0'..=b'9' | b'.' | b'+' | b'-' => {
                if let Some((num, consumed)) = parse_float_fast(&data[i..]) {
                    elements.push(TextElement::Offset(num));
                    i += consumed;
                } else {
                    return None;
                }
            }
            _ => {
                i += 1;
            }
        }
    }
}

/// Parse a name `/Name` from bytes. Returns (name_string, position_after_name).
#[inline]
fn parse_name_fast(data: &[u8], start: usize) -> (String, usize) {
    let mut i = start + 1;
    let name_start = i;
    while i < data.len() && !is_whitespace_or_delimiter(data[i]) {
        i += 1;
    }
    let raw = &data[name_start..i];
    (crate::lexer::decode_name_escapes(raw), i)
}

/// Right-aligns the operands a fixed-arity operator is defined by.
///
/// Every reader below indexes the operand array from zero, so a surplus operand
/// collected ahead of an operator would shift its whole window. Only the
/// trailing operands count (see [`fixed_arity`]); the surplus case is rare, so
/// ordinary content pays one comparison and nothing else (xberg-io/xberg#3383).
fn align_fast_operands(operands: &mut [Option<FastOperand>; 8], name: &str, count: usize) {
    let Some(arity) = fixed_arity(name) else {
        return;
    };
    if count <= arity || count > operands.len() {
        return;
    }
    // `FastOperand` holds names and string bytes and is not `Clone`, so rotate
    // the collected window in place and drop what falls past the operator. ~keep
    operands[..count].rotate_right(arity);
    for slot in &mut operands[arity..] {
        *slot = None;
    }
}

/// The operators `parse_text_operator_fast` reads itself; it leaves every other one to the object parser.
fn is_fast_text_operator(name: &str) -> bool {
    matches!(
        name,
        "BT" | "ET"
            | "Tf"
            | "Td"
            | "TD"
            | "Tm"
            | "T*"
            | "Tj"
            | "TJ"
            | "'"
            | "\""
            | "Tc"
            | "Tw"
            | "Tz"
            | "TL"
            | "Tr"
            | "Ts"
            | "q"
            | "Q"
            | "cm"
            | "rg"
            | "RG"
            | "g"
            | "G"
            | "k"
            | "K"
            | "cs"
            | "CS"
            | "sc"
            | "SC"
            | "scn"
            | "SCN"
            | "gs"
            | "Do"
            | "w"
            | "J"
            | "j"
            | "i"
    )
}

/// Fast parser for a single operator inside a BT/ET text block.
///
/// Returns `Some((remaining_input, operator))` on success, `None` on failure
/// (caller should fall back to the generic `parse_operator_with_operands`).
fn parse_text_operator_fast(input: &[u8]) -> Option<(&[u8], Operator)> {
    let mut pos = 0;
    // Small inline operand stack (max 8 operands for any PDF operator) ~keep
    let mut operands: [Option<FastOperand>; 8] = [None, None, None, None, None, None, None, None];
    let mut op_count: usize = 0;

    loop {
        while pos < input.len() && is_whitespace(input[pos]) {
            pos += 1;
        }
        if pos >= input.len() {
            return None;
        }

        let b = input[pos];
        match b {
            b'0'..=b'9' | b'.' | b'+' | b'-' => {
                // Quick check: a lone '-' or '+' followed by non-digit is not a number ~keep
                if (b == b'-' || b == b'+')
                    && (pos + 1 >= input.len() || (!input[pos + 1].is_ascii_digit() && input[pos + 1] != b'.'))
                {
                    return None;
                }
                if let Some((num, consumed)) = parse_float_fast(&input[pos..]) {
                    if op_count < 8 {
                        operands[op_count] = Some(FastOperand::Number(num));
                        op_count += 1;
                    }
                    pos += consumed;
                } else {
                    return None;
                }
            }
            b'(' => {
                if let Some((bytes, end)) = parse_literal_string_fast(input, pos) {
                    if op_count < 8 {
                        operands[op_count] = Some(FastOperand::StringBytes(bytes));
                        op_count += 1;
                    }
                    pos = end;
                } else {
                    return None;
                }
            }
            b'<' => {
                if pos + 1 < input.len() && input[pos + 1] == b'<' {
                    return None;
                }
                if let Some((bytes, end)) = parse_hex_string_fast(input, pos) {
                    if op_count < 8 {
                        operands[op_count] = Some(FastOperand::StringBytes(bytes));
                        op_count += 1;
                    }
                    pos = end;
                } else {
                    return None;
                }
            }
            b'/' => {
                let (name, end) = parse_name_fast(input, pos);
                if op_count < 8 {
                    operands[op_count] = Some(FastOperand::Name(name));
                    op_count += 1;
                }
                pos = end;
            }
            b'[' => {
                if let Some((elements, end)) = parse_tj_array_fast(input, pos) {
                    if op_count < 8 {
                        operands[op_count] = Some(FastOperand::TextArray(elements));
                        op_count += 1;
                    }
                    pos = end;
                } else {
                    return None;
                }
            }
            c if c.is_ascii_alphabetic() || c == b'\'' || c == b'"' || c == b'*' => {
                let op_start = pos;
                while pos < input.len()
                    && (input[pos].is_ascii_alphanumeric()
                        || input[pos] == b'\''
                        || input[pos] == b'"'
                        || input[pos] == b'*')
                {
                    pos += 1;
                }
                let op_bytes = &input[op_start..pos];
                let rest = &input[pos..];

                if op_bytes == b"true" || op_bytes == b"false" || op_bytes == b"null" {
                    continue;
                }

                let name = std::str::from_utf8(op_bytes).ok()?;
                if !is_fast_text_operator(name) {
                    return None;
                }
                align_fast_operands(&mut operands, name, op_count);
                let operator = build_from_operands(name, &mut operands[..op_count])?;

                return Some((rest, operator));
            }
            _ => {
                return None;
            }
        }
    }
}

// Byte classification for fast graphics scanning.
// 0 = skip (whitespace, digits, dot, sign) — bulk-skippable
// 1 = alpha/quote/star — operator start
// 2 = '(' — literal string start
// 3 = '<' — hex string or dict start
// 4 = '[' — array start
// 5 = '/' — name start
// 6 = '%' — comment start
// 7 = other (unknown byte) ~keep
const SCAN_SKIP: u8 = 0;
const SCAN_ALPHA: u8 = 1;
const SCAN_PAREN: u8 = 2;
const SCAN_ANGLE: u8 = 3;
const SCAN_BRACKET: u8 = 4;
const SCAN_SLASH: u8 = 5;
const SCAN_PERCENT: u8 = 6;
const SCAN_OTHER: u8 = 7;

static BYTE_CLASS: [u8; 256] = {
    let mut t = [SCAN_OTHER; 256];
    t[b' ' as usize] = SCAN_SKIP;
    t[b'\t' as usize] = SCAN_SKIP;
    t[b'\n' as usize] = SCAN_SKIP;
    t[b'\r' as usize] = SCAN_SKIP;
    t[0x00] = SCAN_SKIP;
    t[0x0C] = SCAN_SKIP;
    t[b'0' as usize] = SCAN_SKIP;
    t[b'1' as usize] = SCAN_SKIP;
    t[b'2' as usize] = SCAN_SKIP;
    t[b'3' as usize] = SCAN_SKIP;
    t[b'4' as usize] = SCAN_SKIP;
    t[b'5' as usize] = SCAN_SKIP;
    t[b'6' as usize] = SCAN_SKIP;
    t[b'7' as usize] = SCAN_SKIP;
    t[b'8' as usize] = SCAN_SKIP;
    t[b'9' as usize] = SCAN_SKIP;
    t[b'.' as usize] = SCAN_SKIP;
    t[b'+' as usize] = SCAN_SKIP;
    t[b'-' as usize] = SCAN_SKIP;
    let mut c = b'A';
    while c <= b'Z' {
        t[c as usize] = SCAN_ALPHA;
        c += 1;
    }
    c = b'a';
    while c <= b'z' {
        t[c as usize] = SCAN_ALPHA;
        c += 1;
    }
    t[b'\'' as usize] = SCAN_ALPHA;
    t[b'"' as usize] = SCAN_ALPHA;
    t[b'*' as usize] = SCAN_ALPHA;
    t[b'(' as usize] = SCAN_PAREN;
    t[b'<' as usize] = SCAN_ANGLE;
    t[b'[' as usize] = SCAN_BRACKET;
    t[b'/' as usize] = SCAN_SLASH;
    t[b'%' as usize] = SCAN_PERCENT;
    t
};

fn scan_graphics_region<'a>(
    strings: &mut StringEnds,
    data: &'a [u8],
    consecutive_errors: &mut usize,
) -> ScanResult<'a> {
    let mut i: usize = 0;
    let mut operand_start: usize = 0;
    let mut deferred_depth: u32 = 0;
    let mut deferred_start: usize = 0;
    let len = data.len();

    loop {
        // Bulk-skip whitespace, digits, dots, signs — the most common bytes in graphics streams
        // ~keep
        while i < len && BYTE_CLASS[data[i] as usize] == SCAN_SKIP {
            i += 1;
        }
        if i >= len {
            return ScanResult::EndOfData;
        }

        match BYTE_CLASS[data[i] as usize] {
            SCAN_ALPHA => {
                let first_byte = data[i];
                let second_is_non_alpha = i + 1 >= len || BYTE_CLASS[data[i + 1] as usize] != SCAN_ALPHA;

                // Fast path for common single-char skippable operators.
                // Avoids reading the full operator name and is_skippable check.
                // Path: m(moveto), l(lineto), c(curveto), v/y(curves), h(close)
                // Paint: f/F(fill), B/b(fill+stroke), S/s(stroke), n(endpath), W(clip)
                // State: w(linewidth), d(dash), i(flatness), J/j(cap/join), M(miter)
                // Note: q/Q excluded (need deferred depth tracking). g/G/k/K
                // (gray/cmyk fill-color) also excluded - they mutate persistent
                // colour state that must reach a later BT/Tj when found outside
                // a q/Q scope (see is_color_op_bytes below); they fall through to
                // the slow alpha-scan path so that check can see them. ~keep
                if second_is_non_alpha
                    && matches!(
                        first_byte,
                        b'm' | b'l'
                            | b'c'
                            | b'v'
                            | b'y'
                            | b'h'
                            | b'f'
                            | b'F'
                            | b'B'
                            | b'b'
                            | b'S'
                            | b's'
                            | b'n'
                            | b'W'
                            | b'w'
                            | b'd'
                            | b'i'
                            | b'J'
                            | b'j'
                            | b'M'
                    )
                {
                    i += 1;
                    *consecutive_errors = 0;
                    operand_start = i;
                    continue;
                }

                let op_start = i;
                while i < len
                    && (data[i].is_ascii_alphanumeric() || data[i] == b'\'' || data[i] == b'"' || data[i] == b'*')
                {
                    i += 1;
                }
                let op = &data[op_start..i];

                if op == b"true" || op == b"false" || op == b"null" {
                    *consecutive_errors = 0;
                    continue;
                }

                *consecutive_errors = 0;

                if op == b"q" {
                    if deferred_depth == 0 {
                        deferred_start = operand_start;
                    }
                    deferred_depth += 1;
                    operand_start = i;
                    continue;
                } else if op == b"Q" {
                    if deferred_depth > 0 {
                        deferred_depth -= 1;
                        operand_start = i;
                        continue;
                    }
                    // Unmatched Q outside deferred — emit directly.
                    // Q has no operands; NeedFullParse invokes full nom parser
                    // for a trivial no-operand op (116K triggers for Penrose). ~keep
                    return ScanResult::SimpleOp {
                        op: Operator::RestoreState,
                        rest: &data[i..],
                    };
                } else if deferred_depth > 0 {
                    if op == b"cm" || op == b"gs" || is_skippable_graphics_op_bytes(op) {
                        operand_start = i;
                        continue;
                    }
                    return ScanResult::DeferredThenText {
                        deferred_start: &data[deferred_start..],
                        trigger_start: &data[operand_start..],
                    };
                } else if op == b"BT" {
                    return ScanResult::FoundBT { rest: &data[i..] };
                } else if op == b"BI" {
                    return ScanResult::InlineImage { rest: &data[i..] };
                } else if op == b"cm" {
                    // ConcatMatrix: parse 6 floats inline to avoid nom overhead
                    // (171K triggers/PDF for Murphy). Falls back to NeedFullParse
                    // on malformed operands. ~keep
                    if let Some((a, b, c, d, e, f)) = parse_six_floats(&data[operand_start..op_start]) {
                        return ScanResult::SimpleOp {
                            op: Operator::Cm { a, b, c, d, e, f },
                            rest: &data[i..],
                        };
                    }
                    return ScanResult::NeedFullParse {
                        operand_start: &data[operand_start..],
                        after_op: &data[i..],
                    };
                } else if is_color_op_bytes(op) {
                    // Outside any q/Q scope (deferred_depth == 0) nothing
                    // will revert this colour change before the next BT -
                    // route through the full parser so the handler applies
                    // it to GraphicsState instead of silently dropping it. ~keep
                    return ScanResult::NeedFullParse {
                        operand_start: &data[operand_start..],
                        after_op: &data[i..],
                    };
                } else if is_skippable_graphics_op_bytes(op) {
                    operand_start = i;
                    continue;
                } else {
                    return ScanResult::NeedFullParse {
                        operand_start: &data[operand_start..],
                        after_op: &data[i..],
                    };
                }
            }

            SCAN_PAREN => {
                skip_scanned_object(strings.end_in(data, i), &mut i, &mut operand_start, consecutive_errors);
            }

            SCAN_ANGLE => {
                let end = if i + 1 < len && data[i + 1] == b'<' {
                    strings.dict_end_in(data, i, BaseRead::ToCloseAndString)
                } else {
                    strings.hex_string_end_in(data, i)
                };
                skip_scanned_object(end, &mut i, &mut operand_start, consecutive_errors);
            }

            SCAN_BRACKET => {
                let end = array_end_in(strings, data, i);
                skip_scanned_object(end, &mut i, &mut operand_start, consecutive_errors);
            }

            SCAN_SLASH => {
                i = skip_name_raw(data, i);
                *consecutive_errors = 0;
            }

            SCAN_PERCENT => {
                while i < len && data[i] != b'\n' && data[i] != b'\r' {
                    i += 1;
                }
                *consecutive_errors = 0;
            }

            _ => {
                i += 1;
                *consecutive_errors += 1;
            }
        }

        if *consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
            return ScanResult::TooManyErrors { remaining: &data[i..] };
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod operand_tests;
#[cfg(test)]
mod scan_bound_tests;
#[cfg(test)]
mod unclosed_string_tests;
