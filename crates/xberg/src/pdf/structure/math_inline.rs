//! Inline math runs inside PDF text lines.
//!
//! The native PDF route has no geometry for a formula that sits inside a sentence,
//! so a prose paragraph keeps its equation as ordinary characters. This module
//! decides which part of a text line reads as math, using the same character
//! vocabulary as the paragraph-level formula classifier (`super::classify`).
//!
//! A run qualifies only when it carries a relational operator or a superscript and
//! every token in it reads as mathematics. An arithmetic sign alone is not enough:
//! `C++`, `a+b` and `well-known` are ordinary prose.

/// Longest token run accepted as one inline formula.
const MAX_RUN_TOKENS: usize = 12;

/// Multi-letter names that are operands or functions rather than prose.
const MATH_NAMES: &[&str] = &[
    "sin", "cos", "tan", "cot", "sec", "csc", "log", "ln", "lim", "exp", "max", "min", "sup", "inf", "det", "arcsin",
    "arccos", "arctan", "sinh", "cosh", "tanh", "pi", "sqrt", "cbrt", "abs", "gcd", "lcm", "mod", "sgn", "deg", "arg",
    "dim", "ker", "erf",
];

/// What a token contributes to a math run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Carries a value: a number, a variable, a function name or a bracketed term.
    Operand,
    /// Carries only operator or grouping characters.
    Operator,
}

/// One math-candidate token, with its content span inside the paragraph.
#[derive(Debug, Clone, Copy)]
struct Token {
    start: usize,
    end: usize,
    role: Role,
    /// The token holds a relational operator (`=`, `<`, `≤`, `→`, ...).
    relation: bool,
    /// The token holds a superscript marker.
    superscript: bool,
    /// A comma or semicolon follows the token, so a relation after it starts a new clause.
    separator: bool,
}

/// Byte ranges of the math runs inside `text`, in order and without overlap.
///
/// Ranges exclude surrounding whitespace and sentence punctuation, so a trailing
/// full stop stays prose.
pub(crate) fn inline_math_annotations(text: &str) -> Vec<(u32, u32)> {
    let mut spans = Vec::new();
    let mut run: Vec<Token> = Vec::new();
    let citations = citation_ranges(text);
    for token in tokenize(text) {
        match token {
            Some(token) if is_citation_token(text, &citations, &run, &token) => flush_run(text, &mut run, &mut spans),
            Some(token) => run.push(token),
            None => flush_run(text, &mut run, &mut spans),
        }
    }
    flush_run(text, &mut run, &mut spans);
    spans
}

/// Emit the math of one run, then clear it. A bracket that pairs with no other is prose: it cuts
/// the run, and each side is judged as a run of its own.
fn flush_run(text: &str, run: &mut Vec<Token>, spans: &mut Vec<(u32, u32)>) {
    let unpaired = unpaired_brackets(text, run);
    for piece in split_at_brackets(text, run, &unpaired) {
        emit_piece(text, piece, spans);
    }
    run.clear();
}

/// Emit one piece when it reads as an equation. Every bracket left in the piece pairs inside it, so
/// a leading operator is dropped unless it opens a group, and a trailing operator is dropped unless
/// it closes one.
fn emit_piece(text: &str, mut piece: Vec<Token>, spans: &mut Vec<(u32, u32)>) {
    let leading = piece
        .iter()
        .take_while(|token| {
            token.role == Role::Operator && !text[token.start..token.end].starts_with(['(', '[', '{', ']'])
        })
        .count();
    piece.drain(..leading);
    let keep = piece
        .iter()
        .rposition(|token| token.role != Role::Operator || text[token.start..token.end].ends_with([')', ']', '}', '[']))
        .map_or(0, |last| last + 1);
    piece.truncate(keep);
    let qualifies = !ends_statement(text, &piece)
        && !run_has_stray_number(text, &piece)
        && !run_juxtaposes_relations(&piece)
        && match piece.len() {
            0 => false,
            1 => piece[0].superscript || (piece[0].relation && run_reads_as_equation(text, &piece)),
            count => {
                count <= MAX_RUN_TOKENS
                    && piece.iter().any(|token| token.relation)
                    && run_reads_as_equation(text, &piece)
            }
        };
    if qualifies && let (Some(first), Some(last)) = (piece.first(), piece.last()) {
        spans.push((first.start as u32, last.end as u32));
    }
}

/// Words that declare the variable an assignment of source code sets (`int x = 512;`,
/// `let mut x = 5;`), matched case-sensitively. `let` is left out, since prose opens an equation
/// with it (`let x = 1;`), and so is `string`, since a formal-language paper writes `the string
/// w = a^n b^n;`.
const DECLARATION_WORDS: &[&str] = &[
    "int", "long", "short", "char", "float", "double", "bool", "boolean", "byte", "auto", "const", "var", "val",
    "unsigned", "signed", "mut", "String",
];

/// Whether the piece is an assignment of source code that a semicolon closes. A semicolon closes an
/// equation of prose as well (`we set x = 2k; then`), so the piece also needs a cue of code: an
/// equals sign with no space around it (`a=w+v;`, `mName=name;`), a declaration before it
/// (`int x = 512;`, `std::size_t n = 0;`), or another such statement right before or after it
/// on its line, with no word of prose between. A semicolon inside the piece separates the clauses
/// of one equation (`a = 1; b = 2;`), and an inequality it closes (`ξ < x < ξ + δ;`) is prose
/// math (#3929).
fn ends_statement(text: &str, piece: &[Token]) -> bool {
    let (Some(first), Some(last)) = (piece.first(), piece.last()) else {
        return false;
    };
    let body = &text[first.start..last.end];
    let assignment = text[last.end..].starts_with(';')
        && body.contains('=')
        && body.chars().all(|ch| ch == '=' || !is_math_relation(ch));
    assignment
        && (has_unspaced_equals(body)
            || follows_declaration(&text[..first.start])
            || opens_with_declaration(body)
            || beside_statement(&text[..first.start], &text[last.end + 1..]))
}

/// Whether a word of `body` holds an equals sign between two other characters (`a=w+v`).
fn has_unspaced_equals(body: &str) -> bool {
    body.split_whitespace()
        .any(|word| word.contains('=') && !word.starts_with('=') && !word.ends_with('='))
}

/// Whether the last word of `before` declares a variable: one of [`DECLARATION_WORDS`], a type
/// named `*_t` or a sized integer (`uint32_t`, `int64`, `u8`), or a qualified name (`std::string`).
/// A bracket the word opens with is skipped, so `for (int i = 0;` declares `i`.
fn follows_declaration(before: &str) -> bool {
    before
        .split_whitespace()
        .next_back()
        .map(|word| word.trim_start_matches(['(', '{', '[']))
        .is_some_and(is_declaration_word)
}

/// Whether the piece itself opens with a declaration: a type that reads as an operand (`uint32_t`,
/// `int64`) joins the run, so `uint32_t n = 0;` arrives as one piece.
fn opens_with_declaration(body: &str) -> bool {
    let mut words = body.split_whitespace();
    words.next().is_some_and(is_declaration_word)
        && words
            .next()
            .and_then(|word| word.chars().next())
            .is_some_and(|ch| ch.is_alphabetic() || matches!(ch, '_' | '*' | '&'))
}

fn is_declaration_word(word: &str) -> bool {
    word.contains("::")
        || DECLARATION_WORDS.contains(&word)
        || word.strip_suffix("_t").is_some_and(|name| {
            name.len() >= 2 && name.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        })
        || is_sized_integer(word)
}

/// `int8` to `uint64`, with or without `_t`, and Rust's `i8` to `u128`. Only the type widths count,
/// so a subscripted variable whose subscript the text layer flattened (`u1`, `i2`) is not a type.
fn is_sized_integer(word: &str) -> bool {
    let word = word.strip_suffix("_t").unwrap_or(word);
    ["uint", "int", "u", "i"].iter().any(|prefix| {
        word.strip_prefix(prefix)
            .is_some_and(|bits| matches!(bits, "8" | "16" | "32" | "64" | "128"))
    })
}

/// Whether a statement closed by a semicolon sits right before `before` ends or right after
/// `after` starts, on the same line: `x = 1; y = 2;` read as two pieces.
fn beside_statement(before: &str, after: &str) -> bool {
    let previous = before
        .trim_end_matches([' ', '\t'])
        .strip_suffix(';')
        .map(|rest| rest.rsplit([';', '\n']).next().unwrap_or(rest));
    let next = after
        .split_once(';')
        .map(|(clause, _)| clause)
        .filter(|clause| !clause.contains('\n'));
    previous.is_some_and(reads_as_statement) || next.is_some_and(reads_as_statement)
}

/// Whether `clause` is an assignment without a word of prose: every word of two letters or more is a
/// declaration. A clause holding a citation bracket (`x = 1 [4]`) is prose.
fn reads_as_statement(clause: &str) -> bool {
    clause.contains('=')
        && !clause.contains('[')
        && clause
            .split_whitespace()
            .all(|word| word.chars().count() < 2 || !word.chars().all(char::is_alphabetic) || is_declaration_word(word))
}

/// A bracket that the scan has read and not yet paired.
struct OpenBracket {
    ch: char,
    at: usize,
    /// Commas read since it opened, outside every group nested in it.
    commas: usize,
}

/// Whether the bracket `first` and the later bracket `second` bound one group. The same kind
/// pairs (`(` `)`). A round and a square bracket pair when exactly one comma separates the
/// endpoints of the group: `[0, 1)` and `(0, 1]`, and the reversed `]0, 1[`. A brace pairs
/// with a brace only.
fn brackets_pair(first: char, second: char, commas: usize) -> bool {
    match (first, second) {
        ('(', ')') | ('[', ']') | ('{', '}') => true,
        ('(', ']') | ('[', ')') | (']', '[') => commas == 1,
        _ => false,
    }
}

/// Byte offsets of the brackets in `run` that pair with no other bracket, in order.
///
/// One pass with a stack of open brackets. A bracket pairs with the one on top of the stack when
/// [`brackets_pair`] says so. A closer that does not pair leaves every bracket still open
/// unpaired, as it is itself, so a later matching closer cannot reach across it. A `]` that does
/// not pair stays on the stack, because it can open the reversed interval `]0, 1[`. ~keep
fn unpaired_brackets(text: &str, run: &[Token]) -> Vec<usize> {
    let (Some(first), Some(last)) = (run.first(), run.last()) else {
        return Vec::new();
    };
    let mut open: Vec<OpenBracket> = Vec::new();
    let mut unpaired = Vec::new();
    for (offset, ch) in text[first.start..last.end].char_indices() {
        let at = first.start + offset;
        if ch == ',' {
            if let Some(top) = open.last_mut() {
                top.commas += 1;
            }
        } else if !is_bracket(ch) {
            continue;
        } else if open.last().is_some_and(|top| brackets_pair(top.ch, ch, top.commas)) {
            open.pop();
        } else if matches!(ch, '(' | '[' | '{' | ']') {
            if ch == ']' {
                unpaired.extend(open.drain(..).map(|bracket| bracket.at));
            }
            open.push(OpenBracket { ch, at, commas: 0 });
        } else {
            unpaired.extend(open.drain(..).map(|bracket| bracket.at));
            unpaired.push(at);
        }
    }
    unpaired.extend(open.drain(..).map(|bracket| bracket.at));
    unpaired
}

/// The pieces of `run` between the brackets at `unpaired`. A token that holds one is cut into the
/// text before and after it, and each part is classified again on its own; the bracket itself
/// stays prose and ends the piece.
fn split_at_brackets(text: &str, run: &[Token], unpaired: &[usize]) -> Vec<Vec<Token>> {
    fn add_token(pieces: &mut Vec<Vec<Token>>, token: Option<Token>) {
        match (token, pieces.last_mut()) {
            (Some(token), Some(piece)) => piece.push(token),
            _ => pieces.push(Vec::new()),
        }
    }
    fn add_part(text: &str, from: usize, to: usize, pieces: &mut Vec<Vec<Token>>) {
        if from < to {
            add_token(pieces, classify_token(&text[from..to], from, to));
        }
    }
    let mut pieces: Vec<Vec<Token>> = vec![Vec::new()];
    let mut next = 0usize;
    for token in run {
        if unpaired.get(next).is_none_or(|&at| at >= token.end) {
            add_token(&mut pieces, Some(*token));
            continue;
        }
        let mut from = token.start;
        while let Some(&at) = unpaired.get(next).filter(|&&at| at < token.end) {
            add_part(text, from, at, &mut pieces);
            pieces.push(Vec::new());
            from = at + 1;
            next += 1;
        }
        add_part(text, from, token.end, &mut pieces);
    }
    pieces
}

/// Byte ranges of bracketed reference lists (`[45, 48]`, `[3-5]`).
///
/// Markdown escapes the brackets inside a math span, so a citation written into a run
/// would reach the reader as `&#91;45, 48&#93;`.
fn citation_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut search = 0usize;
    while let Some(offset) = text[search..].find('[') {
        let open = search + offset;
        let Some(close) = text[open..].find(']').map(|index| open + index) else {
            break;
        };
        let inner = &text[open + 1..close];
        let is_list = inner.chars().any(|ch| ch.is_ascii_digit())
            && inner
                .chars()
                .all(|ch| ch.is_ascii_digit() || ch.is_whitespace() || matches!(ch, ',' | '-' | '\u{2013}'));
        if is_list {
            ranges.push((open, close + 1));
        }
        search = open + 1;
    }
    ranges
}

/// Whether `token` sits in a reference list that no unfinished operator or relation in `run`
/// governs; a complete compact equation (`V≥2t`) does not govern the list after it.
///
/// An interval after a relation (`x ∈ [0, 1]`) is math; the same brackets after a
/// word are a citation.
fn is_citation_token(text: &str, citations: &[(usize, usize)], run: &[Token], token: &Token) -> bool {
    let Some(&(start, _)) = citations
        .iter()
        .find(|&&(start, end)| token.start >= start && token.end <= end)
    else {
        return false;
    };
    match run.last() {
        Some(previous) if previous.start >= start => false,
        Some(previous) => {
            let unfinished_relation = previous.relation
                && text
                    .get(previous.start..previous.end)
                    .is_some_and(|body| body.ends_with(is_math_relation));
            !(previous.role == Role::Operator || unfinished_relation)
        }
        None => true,
    }
}

/// Whether two relations in the run sit side by side with no operator between them.
///
/// `L = 4 L = 200` and `L=6 L=8` are separate labels set next to each other, not one
/// equation; `a = b = c` and `a = b + c = d` chain through a shared operand or an operator,
/// and a comma or semicolon (`x = 1, y = 2`) separates two clauses that are each math.
fn run_juxtaposes_relations(run: &[Token]) -> bool {
    let mut previous_compact: Option<bool> = None;
    let mut operands = 0usize;
    let mut operator = false;
    for token in run {
        if token.relation {
            let compact = token.role == Role::Operand;
            if let Some(previous) = previous_compact
                && !operator
                && operands + usize::from(previous) + usize::from(compact) >= 2
            {
                return true;
            }
            previous_compact = Some(compact);
            operands = 0;
            operator = false;
        } else if token.role == Role::Operator {
            operator = true;
        } else {
            operands += 1;
        }
        operator |= token.separator;
    }
    false
}

/// Whether a line sets spaced relations side by side, as a row of labelled values does.
///
/// `w0 = 2b7e1516 w1 = 28aed2a6` holds two operands with no operator or separator
/// between its relations, so it is several assignments, not one equation. Every term
/// counts, including a two-letter word (`x = ab y = cd`) that the inline tokenizer reads
/// as prose: [`relations_join_operands`] already accepts it as an operand of a standalone
/// line. Punctuation alone or after a term (`x = a : b = c`, `x = a: b = c`) and an operator
/// written against its operand (`a = b +c = d`, `a = b +( c ) = d`) join the relations;
/// inside a bracketed group they join only the group's own terms.
///
/// A bracketed group is one operand (`α = ( 1 ) β = ( 2 )`, `a = ( 2 x ) = b`), and none
/// when it follows an operand it applies to (`y = f ( x ) = g ( x )`). A spaced operand right
/// after a group that holds more than numbers and arithmetic multiplies it (`a = ( b ) c = d`,
/// while `x = ( 1 + 2 ) y = 3` stays side by side). The left
/// side of a compact relation is the operand before it (`x = 1 y=2`), unless it follows a
/// membership relation and is more than a plain or indexed identifier or number. A big
/// operator's summand after its membership range is not a second operand (`∑ x∈ S x_1≤∞`,
/// `∑ x∈ S x_1 ≤ ∞`) unless a group around the operator closed first (`( ∑ z ) ∈ S y_1=2`).
/// The right side of a compact relation is never counted, so `x=1 y = 2` reads as one
/// equation while `x = 1 y=2` does not.
pub(super) fn relations_side_by_side(text: &str) -> bool {
    text.lines().any(|line| {
        let mut terms = SideBySideTerms::default();
        let mut after_relation = false;
        let mut previous_relation = None;
        for raw in line.split_whitespace() {
            let body = raw.trim_end_matches(['.', ',', ';', ':', '!', '?']);
            if let Some(relation) = body.find(is_math_relation) {
                let prefix = &body[..relation];
                let follows_membership = matches!(previous_relation, Some('\u{2208}' | '\u{2209}'));
                if !prefix.is_empty() && (!follows_membership || is_bare_identifier(prefix)) {
                    terms.count_left_side(prefix);
                } else {
                    // ~keep An uncounted prefix still opens and closes groups (`x)=`).
                    terms.track_brackets(prefix);
                    terms.close_group();
                }
                // ~keep After a big operator's range (`∑ x∈ S`) comes its summand, not the
                // operand of an independent relation.
                let summand = follows_membership && terms.bound_big_operator.is_some();
                if after_relation && !summand && !terms.operator && terms.operands >= 2 {
                    return true;
                }
                after_relation = true;
                previous_relation = body[relation..].chars().next();
                terms.bound_big_operator = terms.big_operator.take();
                terms.start_relation(&body[relation..]);
            } else {
                terms.count(body);
            }
            terms.operator |= terms.depth == 0 && raw[body.len()..].contains([',', ';', ':']);
        }
        false
    })
}

/// The terms counted since the last relation of a line, for [`relations_side_by_side`].
#[derive(Default)]
struct SideBySideTerms {
    operands: usize,
    operator: bool,
    /// Open brackets around the current term.
    depth: usize,
    /// Whether the open bracketed group has already counted as an operand, or applies to the
    /// operand before it.
    group_counted: bool,
    previous_operand: bool,
    /// Whether the open or last bracketed group opened a term and applies to no operand before
    /// it, so it can be a whole operand (`( b )`, not `f( x )`, `f ( x )` or `(x)+f(x)`).
    group_whole: bool,
    /// Whether a whole group closed outside every group with at most binary operators after it,
    /// so a group opened next is part of the same whole operand (`(a)(b)`, `(a) (b)`, `(b)+(c)`).
    after_whole_group: bool,
    /// Whether the open or last bracketed group holds only numbers and arithmetic, as an equation
    /// label or a numeric value does.
    group_numeric: bool,
    /// Whether the last term closed a group that holds more than numbers and arithmetic, so a
    /// spaced operand right after it is a factor of the group (`a = ( b ) c = d`), not an
    /// operand of its own.
    factor_group: bool,
    /// The depth of the last big operator (`∑`) since the relation, until a group around it closes.
    big_operator: Option<usize>,
    /// The depth of the big operator the last relation bounds, until a group around it closes.
    bound_big_operator: Option<usize>,
}

impl SideBySideTerms {
    /// Counts `term` as an operand or a joining operator; a term of brackets alone opens or
    /// closes a group.
    fn count(&mut self, term: &str) {
        let factor = std::mem::take(&mut self.factor_group);
        let before = self.depth;
        let (joins, joins_group) = self.track_brackets(term);
        // ~keep Only a group that is the whole operand; a call such as `sin(x)` is not one.
        let closes_group = self.depth == 0 && term.ends_with([')', ']', '}']) && self.group_whole;
        self.factor_group = closes_group && !self.group_numeric;
        if !term.is_empty() && term.chars().all(is_bracket) {
            if before == 0 && self.depth > 0 {
                self.group_counted = self.previous_operand;
            }
            self.previous_operand |= self.depth == 0;
            self.close_group();
            return;
        }
        if !term.chars().any(|ch| ch.is_alphanumeric() || is_operand_symbol(ch))
            || term.starts_with(is_binary_operator)
            || term.ends_with(is_binary_operator)
        {
            self.operator |= joins;
            self.previous_operand = false;
        } else {
            if (before == 0 && !factor) || (before > 0 && !self.group_counted) {
                self.operands += 1;
            }
            self.operator |= joins_group;
            self.group_counted |= self.depth > 0;
            self.previous_operand = true;
        }
        self.close_group();
    }

    /// Counts `term` as the left side of a compact relation (`y=3`), which belongs to that
    /// relation even right after a group.
    fn count_left_side(&mut self, term: &str) {
        self.factor_group = false;
        self.count(term);
    }

    /// Starts the terms after a relation, keeping only the brackets the relation token leaves open.
    fn start_relation(&mut self, relation: &str) {
        self.operands = 0;
        self.operator = false;
        self.group_counted = false;
        self.previous_operand = false;
        self.factor_group = false;
        self.after_whole_group = false;
        // ~keep A group right after the relation opens its right side (`=( b )`).
        self.track_brackets(relation.trim_start_matches(is_math_relation));
        self.close_group();
    }

    /// Tracks the brackets of `text`, whether its group holds only numbers and arithmetic and the
    /// big operators a group still holds open. Returns whether `text` holds a joining character (an operator or
    /// punctuation) outside every group, each character judged at its own depth (`+(`, `)+`), and
    /// whether a binary operator there is written against a group another term opens or closes
    /// (`)+c`, `c+(`), unlike one inside a compact operand (`f(x)+1`).
    fn track_brackets(&mut self, text: &str) -> (bool, bool) {
        let mut joins = false;
        let mut joins_group = false;
        let mut previous = None;
        // ~keep Brackets opened in `text` and still open, the level of one opened right after an
        // operator, and whether the last character closed a group another term opened.
        let mut open_here = 0usize;
        let mut opened_after_operator: Option<usize> = None;
        let mut closed_elsewhere = false;
        for (index, ch) in text.chars().enumerate() {
            if self.depth == 0 {
                joins_group |= is_binary_operator(ch) && closed_elsewhere;
                if matches!(ch, '(' | '[' | '{') && previous.is_some_and(is_binary_operator) {
                    opened_after_operator = Some(open_here + 1);
                }
            }
            previous = Some(ch);
            closed_elsewhere = false;
            let after_whole_group = std::mem::take(&mut self.after_whole_group);
            match ch {
                '(' | '[' | '{' => {
                    if self.depth == 0 {
                        // ~keep A group continuing a whole operand keeps that operand's numeric
                        // status, so `(a)(2)` reads like `(a)(b)`.
                        self.group_numeric |= !after_whole_group;
                        self.group_whole = (index == 0 && !self.previous_operand) || after_whole_group;
                    }
                    self.depth += 1;
                    open_here += 1;
                }
                ')' | ']' | '}' => {
                    if open_here > 0 {
                        open_here -= 1;
                        if opened_after_operator.is_some_and(|level| open_here < level) {
                            opened_after_operator = None;
                        }
                    } else {
                        closed_elsewhere = true;
                    }
                    self.after_whole_group = self.depth == 1 && self.group_whole;
                    self.depth = self.depth.saturating_sub(1);
                    if self.big_operator.is_some_and(|depth| self.depth < depth) {
                        self.big_operator = None;
                    }
                    if self.bound_big_operator.is_some_and(|depth| self.depth < depth) {
                        self.bound_big_operator = None;
                    }
                }
                _ if is_big_operator(ch) => {
                    self.big_operator = Some(self.depth);
                    if self.depth > 0 {
                        self.group_numeric = false;
                    } else {
                        joins = true;
                    }
                }
                _ if self.depth == 0 && is_binary_operator(ch) => {
                    self.after_whole_group = after_whole_group;
                    joins = true;
                }
                _ if self.depth > 0 => {
                    self.group_numeric &= ch.is_ascii_digit() || matches!(ch, '.' | '^') || is_binary_operator(ch)
                }
                _ => joins |= !ch.is_alphanumeric() && !is_operand_symbol(ch),
            }
        }
        (joins, joins_group || opened_after_operator.is_some())
    }

    fn close_group(&mut self) {
        if self.depth == 0 {
            self.group_counted = false;
        }
    }
}

/// A plain or indexed identifier or number (`y`, `y_1`, `x'`, `12`).
fn is_bare_identifier(term: &str) -> bool {
    term.chars()
        .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '\'' | '\u{2032}'))
}

/// N-ary operators whose range a membership relation can bound (`∑ x∈ S`).
fn is_big_operator(ch: char) -> bool {
    matches!(
        ch,
        '\u{2211}' | '\u{220F}' | '\u{2210}' | '\u{22C0}' | '\u{22C1}' | '\u{22C2}' | '\u{22C3}' | '\u{222B}'
    )
}

fn is_bracket(ch: char) -> bool {
    matches!(ch, '(' | ')' | '[' | ']' | '{' | '}')
}

/// Arithmetic and set operators that join the operands on either side of them.
fn is_binary_operator(ch: char) -> bool {
    matches!(
        ch,
        '+' | '-'
            | '\u{2010}'
            | '\u{2011}'
            | '*'
            | '/'
            | '\u{2212}'
            | '\u{00B1}'
            | '\u{00D7}'
            | '\u{00F7}'
            | '\u{00B7}'
            | '\u{22C5}'
            | '\u{222A}'
            | '\u{2229}'
            | '\u{2216}'
    )
}

/// Whether a bare number in the run has no relation, operator or operand beside it.
///
/// A row of tick labels or table values (`0.45 0.40 0.25 S = 1`) is not an equation; a
/// number belongs to math as the operand of an adjacent relation or operator, or as the
/// whole-number coefficient of the term it precedes (`2 H2 + O2 -> 2 H2O`, `2 x + 3 y = 7`);
/// a decimal before a variable (`0.35 L = 10`) is a tick label.
fn run_has_stray_number(text: &str, run: &[Token]) -> bool {
    let is_bare_number = |token: &Token| {
        text.get(token.start..token.end).is_some_and(|body| {
            body.chars().any(|ch| ch.is_ascii_digit()) && body.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
        })
    };
    let is_whole_number = |token: &Token| text.get(token.start..token.end).is_some_and(|body| !body.contains('.'));
    let binds = |token: &Token| token.relation || token.role == Role::Operator;
    run.iter().enumerate().any(|(index, token)| {
        is_bare_number(token)
            && !index.checked_sub(1).and_then(|prev| run.get(prev)).is_some_and(binds)
            && !run.get(index + 1).is_some_and(|next| {
                binds(next) || (is_whole_number(token) && next.role == Role::Operand && !is_bare_number(next))
            })
    })
}

/// Whether the source text covered by a run places every relation between two operands.
///
/// A relation token can hold only one of its sides (`x= 5`, `x =5`), so the check spans
/// token boundaries instead of judging each token on its own.
fn run_reads_as_equation(text: &str, run: &[Token]) -> bool {
    match (run.first(), run.last()) {
        (Some(first), Some(last)) => text
            .get(first.start..last.end)
            .is_some_and(|run| relation_run_reads_as_math(run, false)),
        _ => false,
    }
}

/// Classify every whitespace-separated token of `text`; `None` is prose or a line break
/// and breaks a run.
fn tokenize(text: &str) -> Vec<Option<Token>> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    let mut line_break = false;
    for (index, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(token_start) = start.take() {
                tokens.push(classify_token(&text[token_start..index], token_start, index));
            }
            line_break |= ch == '\n';
        } else if start.is_none() {
            if line_break {
                tokens.push(None);
                line_break = false;
            }
            start = Some(index);
        }
    }
    if let Some(token_start) = start {
        tokens.push(classify_token(&text[token_start..], token_start, text.len()));
    }
    tokens
}

/// Classify one token, ignoring trailing sentence punctuation.
fn classify_token(raw: &str, start: usize, end: usize) -> Option<Token> {
    let body = raw.trim_end_matches(['.', ',', ';', ':', '!', '?']);
    let separator = raw[body.len()..].contains([',', ';']);
    let end = end - (raw.len() - body.len());
    if body.is_empty() || has_stray_underscore(body) || has_compound_assignment(body) {
        return None;
    }

    let mut letters = 0usize;
    let mut numeric = 0usize;
    let mut relation = false;
    let mut superscript = false;
    for ch in body.chars() {
        if ch.is_alphabetic() {
            letters += 1;
        } else if ch.is_numeric() {
            numeric += 1;
        } else if is_math_relation(ch) {
            relation = true;
        } else if ch == '^' {
            superscript = true;
        } else if ch != '_' && !is_math_punctuation(ch) {
            return None;
        }
    }

    if letters == 0 && numeric == 0 {
        return Some(Token {
            start,
            end,
            role: if body.chars().any(is_operand_symbol) {
                Role::Operand
            } else {
                Role::Operator
            },
            relation,
            superscript,
            separator,
        });
    }
    // A relation joins its two sides, so a compact equation (`x=y`) is judged by the
    // operands rather than by the token's own letter count. `revenue=growth` remains a
    // pair of English words because neither side is a single-letter, numeric or named
    // operand.
    if relation {
        return relation_token_candidate(body).then_some(Token {
            start,
            end,
            role: Role::Operand,
            relation,
            superscript,
            separator,
        });
    }
    // A word of two letters or more is prose unless it names a function or carries a
    // digit or superscript (`mc^2`, `H2O`, `sin`). An underscore alone is an identifier
    // separator in source text (`full_join`), not evidence of math.
    if letters > 1 && numeric == 0 && !superscript && !is_math_name(body) && longest_word(body) > 1 {
        return None;
    }
    Some(Token {
        start,
        end,
        role: Role::Operand,
        relation,
        superscript,
        separator,
    })
}

/// Whether an underscore in `body` scripts nothing: a subscript (`x_1`, `a)_n`, `y_{i}`) follows
/// an operand and opens its script. A garbled OCR text layer is full of loose underscores
/// (`[_`, `_+!`, `=L(_`, `)_,-_` on NACA report 1135 p. 8), which read as operators had
/// the line written as one `$...$` run.
fn has_stray_underscore(body: &str) -> bool {
    let chars: Vec<char> = body.chars().collect();
    chars.iter().enumerate().any(|(index, &ch)| {
        let after_operand = index
            .checked_sub(1)
            .and_then(|before| chars.get(before))
            .is_some_and(|&before| before.is_alphanumeric() || matches!(before, ')' | ']' | '}'));
        let opens_script = chars
            .get(index + 1)
            .is_some_and(|&next| next.is_alphanumeric() || next == '{');
        ch == '_' && !(after_operand && opens_script)
    })
}

/// Whether an equals sign in `body` follows an arithmetic operator glued to it (`-=`, `+=`, `*=`,
/// `/=`): a compound assignment of source code, never an equation of prose. NACA report 1135
/// p. 34's garbled OCR line `.1092 -= .2602` was written as `$.1092 -= .2602$`. Only `=` glues to
/// the operator: `->`, `<-` and `=>` carry an arrow or a relation of their own, which prose such
/// as `x->0` and `f: A->B` legitimately sets.
fn has_compound_assignment(body: &str) -> bool {
    let mut previous = None;
    for ch in body.chars() {
        if ch == '=' && previous.is_some_and(|before| matches!(before, '+' | '-' | '\u{2212}' | '*' | '/')) {
            return true;
        }
        previous = Some(ch);
    }
    false
}

/// Letters in the longest unbroken run of `body`: `f(x)` holds single-letter variables
/// around punctuation, `mc` holds one two-letter word.
fn longest_word(body: &str) -> usize {
    body.split(|ch: char| !ch.is_alphabetic())
        .map(|word| word.chars().count())
        .max()
        .unwrap_or(0)
}

pub(super) fn is_math_name(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    MATH_NAMES.contains(&lower.as_str())
}

/// Operand sides of `body`, grouping a run of relation characters (`==`, `<=`, `>=`,
/// `!=`) as one relation rather than as several.
fn relation_sides(body: &str) -> Vec<&str> {
    let mut sides = Vec::new();
    let mut side_start = 0usize;
    let mut in_relation = false;
    for (index, ch) in body.char_indices() {
        if is_math_relation(ch) {
            if !in_relation {
                sides.push(&body[side_start..index]);
                in_relation = true;
            }
        } else if in_relation {
            in_relation = false;
            side_start = index;
        }
    }
    if in_relation {
        // The token ends inside the relation, so its trailing side was never written.
        sides.push("");
    } else {
        sides.push(&body[side_start..]);
    }
    sides
}

/// Number of operand pieces on one side of a relation, or `None` when a piece is prose.
fn relation_side_operands(side: &str, short_words: bool) -> Option<usize> {
    let mut operands = 0usize;
    let splits = |ch: char| (is_math_punctuation(ch) && !is_operand_symbol(ch)) || ch == '_' || ch.is_whitespace();
    for piece in side.split(splits) {
        if piece.is_empty() {
            continue;
        }
        if !reads_as_operand(piece, short_words) {
            return None;
        }
        operands += 1;
    }
    Some(operands)
}

/// Whether a token holding a relation may join an inline-math run.
///
/// One side may be empty because an adjacent token supplies it (`x= 5`, `x =5`); the run
/// as a whole is validated by [`relation_run_reads_as_math`].
fn relation_token_candidate(body: &str) -> bool {
    let sides = relation_sides(body);
    sides.len() > 1
        && sides
            .into_iter()
            .try_fold(0usize, |operands, side| {
                relation_side_operands(side, false).map(|count| operands + count)
            })
            .is_some_and(|operands| operands > 0)
}

/// Whether `text` holds a relation and every relation has an operand on both sides.
///
/// A standalone line may use short two-letter variables (`xy = z`) that the inline pass,
/// which must keep `revenue=growth` prose, does not accept.
pub(super) fn relations_join_operands(text: &str) -> bool {
    relation_run_reads_as_math(text, true)
}

/// Whether every relation in a candidate run has an operand on both sides.
fn relation_run_reads_as_math(run: &str, short_words: bool) -> bool {
    let sides = relation_sides(run);
    sides.len() > 1
        && sides
            .iter()
            .all(|side| relation_side_operands(side, short_words).is_some_and(|operands| operands > 0))
}

/// Whether one side of a relation reads as an operand: a variable, a number, a product
/// carrying a digit or superscript, or a named function.
fn reads_as_operand(piece: &str, short_words: bool) -> bool {
    if piece.chars().any(is_operand_symbol) {
        return true;
    }
    let mut letters = 0usize;
    let mut digits = 0usize;
    for ch in piece.chars() {
        if ch.is_alphabetic() {
            letters += 1;
        } else if ch.is_numeric() {
            digits += 1;
        }
    }
    if letters == 0 {
        return digits > 0;
    }
    letters <= if short_words { 2 } else { 1 } || digits > 0 || piece.contains('^') || is_math_name(piece)
}

/// Symbols that stand as a value on their own (`x → ∞`, `A = ∅`).
fn is_operand_symbol(ch: char) -> bool {
    matches!(ch, '\u{221E}' | '\u{2205}')
}

/// Relational and set operators that mark a run as an equation.
fn is_math_relation(ch: char) -> bool {
    matches!(
        ch,
        '=' | '!'
            | '<'
            | '>'
            | '\u{2264}'
            | '\u{2265}'
            | '\u{2260}'
            | '\u{2248}'
            | '\u{2261}'
            | '\u{2192}'
            | '\u{2190}'
            | '\u{2194}'
            | '\u{21D2}'
            | '\u{21D0}'
            | '\u{2208}'
            | '\u{2209}'
            | '\u{221D}'
            | '\u{223C}'
    )
}

/// Operator and grouping characters a math token may hold. U+2010 and U+2011 read as `-`:
/// assembled text keeps them until `pipeline::finalize_element_hyphens` maps them.
fn is_math_punctuation(ch: char) -> bool {
    matches!(
        ch,
        '(' | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | '+'
            | '-'
            | '\u{2010}'
            | '\u{2011}'
            | '*'
            | '/'
            | '|'
            | '.'
            | ','
            | '\u{2212}'
            | '\u{00B1}'
            | '\u{00D7}'
            | '\u{00F7}'
            | '\u{22C5}'
            | '\u{2211}'
            | '\u{220F}'
            | '\u{222B}'
            | '\u{221A}'
            | '\u{221E}'
            | '\u{2205}'
            | '\u{222A}'
            | '\u{2229}'
            | '\u{2216}'
    )
}

#[cfg(test)]
mod tests {
    use super::{
        Token, inline_math_annotations, relations_join_operands, relations_side_by_side, split_at_brackets, tokenize,
        unpaired_brackets,
    };

    fn spans(text: &str) -> Vec<&str> {
        inline_math_annotations(text)
            .into_iter()
            .map(|(start, end)| &text[start as usize..end as usize])
            .collect()
    }

    #[test]
    fn should_end_a_run_before_an_opening_bracket_it_does_not_close() {
        assert_eq!(
            spans("when (M \u{2212} m + 1)2 \u{2192} \u{3bb} > 0 (t is a real variable)."),
            ["(M \u{2212} m + 1)2 \u{2192} \u{3bb} > 0"]
        );
        assert_eq!(spans("then x = 0 [t is a real variable]."), ["x = 0"]);
        assert_eq!(spans("then x = 0 {t is a real variable}."), ["x = 0"]);
    }

    #[test]
    fn should_drop_the_operator_a_trimmed_opening_bracket_leaves_at_the_end() {
        assert_eq!(spans("then x = 0 + (t is a real variable)."), ["x = 0"]);
    }

    #[test]
    fn should_drop_the_operator_that_ends_a_run_with_balanced_brackets() {
        assert_eq!(spans("then x = (0) + is true."), ["x = (0)"]);
    }

    #[test]
    fn should_not_close_a_bracket_with_a_closer_of_another_kind() {
        assert_eq!(spans("then x = 0 (t] is true."), ["x = 0"]);
        assert_eq!(spans("then x = 1 + (0, 1} is true."), ["x = 1"]);
        assert_eq!(spans("then x = 1 + [0, 1[ is true."), ["x = 1"]);
        assert_eq!(spans("then x = 1 + ]0, 1] is true."), ["x = 1"]);
        assert_eq!(spans("then x = 1 + {0, 1) is true."), ["x = 1"]);
    }

    #[test]
    fn should_stop_at_a_closer_of_another_kind_even_when_a_matching_closer_follows_it() {
        assert!(spans("then x = (0]) is true.").is_empty());
        assert_eq!(spans("then x = 0 (a] b) is true."), ["x = 0"]);
        assert_eq!(spans("then x = 0 (a} b) is true."), ["x = 0"]);
        assert_eq!(spans("then x = 0 {a] b, c[ d} is true."), ["x = 0"]);
    }

    #[test]
    fn should_stop_at_a_closer_that_the_open_bracket_on_top_does_not_match() {
        assert_eq!(spans("then x = 0 ((a] is true."), ["x = 0"]);
        assert_eq!(spans("then x = 0 [(a] ) is true."), ["x = 0"]);
    }

    #[test]
    fn should_stop_at_a_closer_with_no_opener() {
        assert_eq!(spans("then x = 0 ) is true."), ["x = 0"]);
        assert_eq!(spans("then x = 0) is true."), ["x = 0"]);
    }

    #[test]
    fn should_keep_a_spaced_bracket_pair_that_ends_the_run() {
        assert_eq!(spans("then x = ( 0 ) is true."), ["x = ( 0 )"]);
        assert_eq!(spans("then x = [ 0 ] is true."), ["x = [ 0 ]"]);
        assert_eq!(spans("then ( x = 0 ) is true."), ["( x = 0 )"]);
    }

    #[test]
    fn should_keep_a_spaced_brace_pair_whole() {
        assert_eq!(spans("then { x = 0 } is true."), ["{ x = 0 }"]);
        assert_eq!(spans("then x = {0 } is true."), ["x = {0 }"]);
    }

    #[test]
    fn should_keep_a_trailing_arithmetic_operator_outside_a_spaced_bracket_pair() {
        assert_eq!(spans("then x = ( 0 ) + is true."), ["x = ( 0 )"]);
        assert!(spans("then x = ( 0 + is true.").is_empty());
    }

    #[test]
    fn should_keep_a_bracket_the_run_closes_inside_the_run() {
        assert_eq!(spans("then x = 0 (t) is true."), ["x = 0 (t)"]);
        assert_eq!(spans("then x \u{2208} [0, 1] and more."), ["x \u{2208} [0, 1]"]);
        assert_eq!(spans("then (x = 0) is true."), ["(x = 0)"]);
    }

    #[test]
    fn should_read_a_long_spaced_run_once_when_every_bracket_is_unpaired() {
        let text = format!("x = ({}", " 1 +".repeat(8000));
        let run: Vec<Token> = tokenize(&text).into_iter().map_while(|token| token).collect();
        assert!(run.len() > 10_000, "the run holds {} tokens", run.len());
        assert_eq!(unpaired_brackets(&text, &run).len(), 1);
        let openers = format!("x = {}", "( ".repeat(8000));
        let run: Vec<Token> = tokenize(&openers).into_iter().map_while(|token| token).collect();
        let unpaired = unpaired_brackets(&openers, &run);
        assert_eq!(unpaired.len(), 8000);
        assert!(split_at_brackets(&openers, &run, &unpaired).len() > 8000);
        assert!(spans(&text).is_empty());
    }

    #[test]
    fn should_cut_at_the_first_opening_bracket_when_a_second_one_follows_it() {
        assert_eq!(spans("then x = 0 (t and (u is true."), ["x = 0"]);
        assert_eq!(spans("then x = 0 (t) and (u is true."), ["x = 0 (t)"]);
    }

    #[test]
    fn should_keep_the_math_after_an_opener_that_closes_in_prose() {
        assert_eq!(spans("then (x = 0 and y is true)"), ["x = 0"]);
        assert_eq!(spans("then ( x = 0 is true."), ["x = 0"]);
        assert_eq!(
            spans("The field vanishes as (t \u{2208} [0, T) holds at the boundary)."),
            ["t \u{2208} [0, T)"]
        );
        assert_eq!(
            spans("We take the bound (F(x) = P(X \u{2264} x) holds in this study)."),
            ["F(x) = P(X \u{2264} x)"]
        );
    }

    #[test]
    fn should_keep_the_math_before_a_closer_that_opens_in_prose() {
        assert_eq!(spans("Choose a value (for example x = 0) in this range."), ["x = 0"]);
        assert_eq!(spans("then x \u{2208} [0, 1)) is true."), ["x \u{2208} [0, 1)"]);
        assert_eq!(
            spans("The field vanishes (for example B = 0) at the boundary."),
            ["B = 0"]
        );
        assert_eq!(
            spans("Pick a sample size (for example n = 30) in this study."),
            ["n = 30"]
        );
        assert_eq!(
            spans("Pick a size (for example x = ( 0 )) in this study."),
            ["x = ( 0 )"]
        );
    }

    #[test]
    fn should_pair_a_half_open_interval_written_with_two_bracket_kinds() {
        assert_eq!(spans("then x \u{2208} [0, 1) is true."), ["x \u{2208} [0, 1)"]);
        assert_eq!(spans("then x \u{2208} (0, 1] is true."), ["x \u{2208} (0, 1]"]);
        assert_eq!(spans("then x\u{2208}[0,1) is true."), ["x\u{2208}[0,1)"]);
        assert_eq!(
            spans("then x \u{2208} (\u{2212}\u{221e}, 0] is true."),
            ["x \u{2208} (\u{2212}\u{221e}, 0]"]
        );
        assert_eq!(spans("then x \u{2208} [0, (1)) is true."), ["x \u{2208} [0, (1))"]);
        assert_eq!(
            spans("then x \u{2208} [0, 1) \u{222a} (2, 3] is true."),
            ["x \u{2208} [0, 1) \u{222a} (2, 3]"]
        );
        assert_eq!(
            spans("For every time t \u{2208} [0, T) the field stays constant."),
            ["t \u{2208} [0, T)"]
        );
        assert_eq!(
            spans("In the sample we take p \u{2208} (0, 1] as the bound."),
            ["p \u{2208} (0, 1]"]
        );
    }

    #[test]
    fn should_pair_a_spaced_half_open_interval() {
        assert_eq!(spans("then x \u{2208} [ 0, 1 ) is true."), ["x \u{2208} [ 0, 1 )"]);
        assert_eq!(spans("then x \u{2208} ( 0, 1 ] is true."), ["x \u{2208} ( 0, 1 ]"]);
        assert!(spans("then x \u{2208} [ 0 , 1 ) is true.").is_empty());
    }

    #[test]
    fn should_count_only_the_commas_of_the_group_itself_for_an_interval() {
        assert_eq!(
            spans("then x \u{2208} [0, (1, 2)) is true."),
            ["x \u{2208} [0, (1, 2))"]
        );
        assert!(spans("then x \u{2208} [0, 1, (2, 3)) is true.").is_empty());
    }

    #[test]
    fn should_pair_a_reversed_interval() {
        assert_eq!(spans("then x \u{2208} ]0, 1[ is true."), ["x \u{2208} ]0, 1["]);
        assert!(spans("then x \u{2208} ]0, 1, 2[ is true.").is_empty());
        assert_eq!(spans("then x \u{2208} ]0, 1 [ is true."), ["x \u{2208} ]0, 1 ["]);
        assert_eq!(spans("then x = 1 + ]0, 1 [ is true."), ["x = 1 + ]0, 1 ["]);
        assert_eq!(spans("then ] 0, 1[ = y is true."), ["] 0, 1[ = y"]);
        assert_eq!(spans("then ] 0, 1 [ = y is true."), ["] 0, 1 [ = y"]);
    }

    #[test]
    fn should_keep_a_leading_half_open_interval_in_its_span() {
        assert_eq!(spans("then [ 0, 1) = y is true."), ["[ 0, 1) = y"]);
        assert_eq!(spans("then [ 0, 1 ) = y is true."), ["[ 0, 1 ) = y"]);
    }

    #[test]
    fn should_keep_an_opener_nested_after_a_comma_whole() {
        assert_eq!(spans("then y = f(a, (b + c)) is true."), ["y = f(a, (b + c))"]);
        assert_eq!(spans("then y = [a, [b]] is true."), ["y = [a, [b]]"]);
    }

    /// Assert the span of each input; an empty expected span means no span.
    fn assert_each_span(cases: &[(&str, &str)]) {
        for &(input, expected) in cases {
            let want: Vec<&str> = if expected.is_empty() {
                Vec::new()
            } else {
                vec![expected]
            };
            assert_eq!(spans(input), want, "{input}");
        }
    }

    #[test]
    fn should_pair_a_round_opener_with_each_closer_by_kind_and_comma_count() {
        assert_each_span(&[
            ("then x \u{2208} (a) is true.", "x \u{2208} (a)"),
            ("then x \u{2208} (a ) is true.", "x \u{2208} (a )"),
            ("then x \u{2208} (a, b) is true.", "x \u{2208} (a, b)"),
            ("then x \u{2208} (a, b ) is true.", "x \u{2208} (a, b )"),
            ("then x \u{2208} (a, b, c) is true.", "x \u{2208} (a, b, c)"),
            ("then x \u{2208} (a, b, c ) is true.", "x \u{2208} (a, b, c )"),
            ("then x \u{2208} (a] is true.", ""),
            ("then x \u{2208} (a ] is true.", ""),
            ("then x \u{2208} (a, b] is true.", "x \u{2208} (a, b]"),
            ("then x \u{2208} (a, b ] is true.", "x \u{2208} (a, b ]"),
            ("then x \u{2208} (a, b, c] is true.", ""),
            ("then x \u{2208} (a, b, c ] is true.", ""),
            ("then x \u{2208} (a[ is true.", ""),
            ("then x \u{2208} (a [ is true.", ""),
            ("then x \u{2208} (a, b[ is true.", ""),
            ("then x \u{2208} (a, b [ is true.", ""),
            ("then x \u{2208} (a, b, c[ is true.", ""),
            ("then x \u{2208} (a, b, c [ is true.", ""),
            ("then x \u{2208} (a} is true.", ""),
            ("then x \u{2208} (a } is true.", ""),
            ("then x \u{2208} (a, b} is true.", ""),
            ("then x \u{2208} (a, b } is true.", ""),
            ("then x \u{2208} (a, b, c} is true.", ""),
            ("then x \u{2208} (a, b, c } is true.", ""),
        ]);
    }

    #[test]
    fn should_pair_a_square_opener_with_each_closer_by_kind_and_comma_count() {
        assert_each_span(&[
            ("then x \u{2208} [a) is true.", ""),
            ("then x \u{2208} [a ) is true.", ""),
            ("then x \u{2208} [a, b) is true.", "x \u{2208} [a, b)"),
            ("then x \u{2208} [a, b ) is true.", "x \u{2208} [a, b )"),
            ("then x \u{2208} [a, b, c) is true.", ""),
            ("then x \u{2208} [a, b, c ) is true.", ""),
            ("then x \u{2208} [a] is true.", "x \u{2208} [a]"),
            ("then x \u{2208} [a ] is true.", "x \u{2208} [a ]"),
            ("then x \u{2208} [a, b] is true.", "x \u{2208} [a, b]"),
            ("then x \u{2208} [a, b ] is true.", "x \u{2208} [a, b ]"),
            ("then x \u{2208} [a, b, c] is true.", "x \u{2208} [a, b, c]"),
            ("then x \u{2208} [a, b, c ] is true.", "x \u{2208} [a, b, c ]"),
            ("then x \u{2208} [a[ is true.", ""),
            ("then x \u{2208} [a [ is true.", ""),
            ("then x \u{2208} [a, b[ is true.", ""),
            ("then x \u{2208} [a, b [ is true.", ""),
            ("then x \u{2208} [a, b, c[ is true.", ""),
            ("then x \u{2208} [a, b, c [ is true.", ""),
            ("then x \u{2208} [a} is true.", ""),
            ("then x \u{2208} [a } is true.", ""),
            ("then x \u{2208} [a, b} is true.", ""),
            ("then x \u{2208} [a, b } is true.", ""),
            ("then x \u{2208} [a, b, c} is true.", ""),
            ("then x \u{2208} [a, b, c } is true.", ""),
        ]);
    }

    #[test]
    fn should_pair_a_reversed_square_opener_with_each_closer_by_kind_and_comma_count() {
        assert_each_span(&[
            ("then x \u{2208} ]a) is true.", ""),
            ("then x \u{2208} ]a ) is true.", ""),
            ("then x \u{2208} ]a, b) is true.", ""),
            ("then x \u{2208} ]a, b ) is true.", ""),
            ("then x \u{2208} ]a, b, c) is true.", ""),
            ("then x \u{2208} ]a, b, c ) is true.", ""),
            ("then x \u{2208} ]a] is true.", ""),
            ("then x \u{2208} ]a ] is true.", ""),
            ("then x \u{2208} ]a, b] is true.", ""),
            ("then x \u{2208} ]a, b ] is true.", ""),
            ("then x \u{2208} ]a, b, c] is true.", ""),
            ("then x \u{2208} ]a, b, c ] is true.", ""),
            ("then x \u{2208} ]a[ is true.", ""),
            ("then x \u{2208} ]a [ is true.", ""),
            ("then x \u{2208} ]a, b[ is true.", "x \u{2208} ]a, b["),
            ("then x \u{2208} ]a, b [ is true.", "x \u{2208} ]a, b ["),
            ("then x \u{2208} ]a, b, c[ is true.", ""),
            ("then x \u{2208} ]a, b, c [ is true.", ""),
            ("then x \u{2208} ]a} is true.", ""),
            ("then x \u{2208} ]a } is true.", ""),
            ("then x \u{2208} ]a, b} is true.", ""),
            ("then x \u{2208} ]a, b } is true.", ""),
            ("then x \u{2208} ]a, b, c} is true.", ""),
            ("then x \u{2208} ]a, b, c } is true.", ""),
        ]);
    }

    #[test]
    fn should_pair_a_brace_opener_with_each_closer_by_kind_and_comma_count() {
        assert_each_span(&[
            ("then x \u{2208} {a) is true.", ""),
            ("then x \u{2208} {a ) is true.", ""),
            ("then x \u{2208} {a, b) is true.", ""),
            ("then x \u{2208} {a, b ) is true.", ""),
            ("then x \u{2208} {a, b, c) is true.", ""),
            ("then x \u{2208} {a, b, c ) is true.", ""),
            ("then x \u{2208} {a] is true.", ""),
            ("then x \u{2208} {a ] is true.", ""),
            ("then x \u{2208} {a, b] is true.", ""),
            ("then x \u{2208} {a, b ] is true.", ""),
            ("then x \u{2208} {a, b, c] is true.", ""),
            ("then x \u{2208} {a, b, c ] is true.", ""),
            ("then x \u{2208} {a[ is true.", ""),
            ("then x \u{2208} {a [ is true.", ""),
            ("then x \u{2208} {a, b[ is true.", ""),
            ("then x \u{2208} {a, b [ is true.", ""),
            ("then x \u{2208} {a, b, c[ is true.", ""),
            ("then x \u{2208} {a, b, c [ is true.", ""),
            ("then x \u{2208} {a} is true.", "x \u{2208} {a}"),
            ("then x \u{2208} {a } is true.", "x \u{2208} {a }"),
            ("then x \u{2208} {a, b} is true.", "x \u{2208} {a, b}"),
            ("then x \u{2208} {a, b } is true.", "x \u{2208} {a, b }"),
            ("then x \u{2208} {a, b, c} is true.", "x \u{2208} {a, b, c}"),
            ("then x \u{2208} {a, b, c } is true.", "x \u{2208} {a, b, c }"),
        ]);
    }

    #[test]
    fn should_read_both_sides_of_a_stray_closer_as_separate_runs() {
        assert_eq!(spans("then x = 0) y = 1 is true."), ["x = 0", "y = 1"]);
    }

    #[test]
    fn should_cut_each_line_at_its_own_unpaired_brackets() {
        assert_eq!(spans("then x = 0) is true.\nthen y = 1) is true."), ["x = 0", "y = 1"]);
        assert_eq!(spans("then x = 0 caf)e is true."), ["x = 0"]);
        assert_eq!(spans("then (x = 0\nthen y = 1) is true."), ["x = 0", "y = 1"]);
    }

    #[test]
    fn should_not_pair_two_bracket_kinds_around_anything_but_two_endpoints() {
        assert!(spans("then x = (0]) is true.").is_empty());
        assert!(spans("then x \u{2208} [0, 1, 2) is true.").is_empty());
        assert!(spans("then x = (0] is true.").is_empty());
        assert!(spans("then x = [0) is true.").is_empty());
        assert!(spans("then x \u{2208} {0, 1) is true.").is_empty());
        assert!(spans("then x \u{2208} {0, 1] is true.").is_empty());
        assert!(spans("then x = [0, 1, (2)) is true.").is_empty());
    }

    #[test]
    fn should_read_relations_without_a_joining_operator_as_side_by_side() {
        let missed: Vec<&str> = [
            "w0 = 2b7e1516 w1 = 28aed2a6",
            "x = ab y = cd",
            "L = 4 L = 200",
            "x \u{2208} S y_1=2",
            "x = ( 1 + 2 ) y=3",
            "x = ( 1 + 2 ) y = 3",
            "x = ( 2^3 ) y = 4",
            "u = sin(x) v = cos(x)",
            "y = f(x) z = g(x)",
            "x = 2(a+b) y = 3",
            "y = f(x)+1 z = 2",
            "x = (2)(3) y = 4",
            "y = (x)+f(x) z = 2",
            "y = f( x ) z = 2",
            "y = f ( x ) z = 2",
            "x \u{2208} S y_1 = 2",
            "( \u{2211} z ) \u{2208} S y_1=2",
            "a = ( \u{2211} x\u{2208} S x ) y=2",
            "a = ( \u{2211} x\u{2208} S x)= 1 y=2",
        ]
        .into_iter()
        .filter(|text| !relations_side_by_side(text))
        .collect();
        let joined: Vec<&str> = [
            "a = b = c",
            "x = 1, y = 2",
            "a = b + c = d",
            "a = b +c = d",
            "a = b+ c = d",
            "x = a \u{00B7} b = c",
            "x = a\ny = b",
            "a = ( b ) = c",
            "a = ( b + c ) = d",
            "a = b +c=d",
            "\u{2211} x\u{2208}S f(x) \u{2264} \u{221E}",
            "\u{2211} x\u{2208} S f(x)\u{2264}\u{221E}",
            "{ x \u{2208} \u{211D} : x > 0 }",
            "x = a : b = c",
            "x = a: b = c",
            "y = f ( x ) = g ( x )",
            "a = ( 2 x ) = b",
            "A = B \u{222A}C=D",
            "a = ( b ) c = d",
            "\u{2211} x\u{2208} S x_1\u{2264}\u{221E}",
            "a = b +( c ) = d",
            "a = ( b )+ c = d",
            "\u{2211} x\u{2208} S x_1 \u{2264} \u{221E}",
            "a = (b) c = d",
            "a =( b ) c = d",
            "a = ( b +c) d = e",
            "a = ( b )+c d = e",
            "x = (a+b)(c+d) y = z",
            "x = (a)(b) c = d",
            "x = (a+b) (c+d) y = z",
            "a = (b)+(c) d = e",
            "x = (a)(2) y = z",
        ]
        .into_iter()
        .filter(|text| relations_side_by_side(text))
        .collect();
        assert_eq!(
            (missed, joined),
            (Vec::new(), Vec::new()),
            "(missed side-by-side rows, chained or separated relations read as side by side)"
        );
    }

    #[test]
    fn should_count_the_left_side_of_a_compact_relation_as_an_operand() {
        assert!(relations_side_by_side("x = 1 y=2"));
    }

    #[test]
    fn should_not_read_a_standalone_bracket_as_a_joining_operator() {
        assert!(relations_side_by_side("\u{03B1} = ( 1 ) \u{03B2} = ( 2 )"));
    }

    #[test]
    fn should_wrap_an_equation_inside_a_sentence() {
        assert_eq!(
            spans("The area of a circle is A = pi r^2 for a radius r."),
            ["A = pi r^2"]
        );
    }

    /// NACA report 1135 p. 8: lines of its garbled OCR text layer read as one `$...$` run
    /// each, through loose underscores taken as operators.
    #[test]
    fn should_leave_garbled_ocr_text_with_loose_underscores_out_of_math() {
        for garbled in [
            "T,,= T, 2.1 [- (5\"+ 1) M, * -- [_ _+! .T -1 =L(_ i-)_,-_ 2]'-' L2,_M,'-(5\"- l)j [adiab, perf] (88b)",
            "1 u2+ _ p_=l 2 , 7 P2 [adiab, perf] (86b)",
        ] {
            assert_eq!(spans(garbled), Vec::<&str>::new(), "{garbled}");
        }
        assert_eq!(spans("so x_1 = y_{i} holds"), ["x_1 = y_{i}"]);
    }

    /// NACA report 1135 p. 34: `-=` glued together is a compound assignment, not a relation.
    #[test]
    fn should_leave_a_compound_assignment_out_of_math() {
        assert_eq!(spans("-_ .1092 -= .2602"), Vec::<&str>::new());
        assert_eq!(spans("then a - b = c holds"), ["a - b = c"]);
        assert_eq!(spans("so x=-1 holds"), ["x=-1"]);
    }

    #[test]
    fn a_slash_before_an_equals_sign_is_a_compound_assignment() {
        assert_eq!(spans("a /= b"), Vec::<&str>::new());
        assert_eq!(spans("n *= 2"), Vec::<&str>::new());
        assert_eq!(spans("so a = b / c holds"), ["a = b / c"]);
    }

    /// Only `=` glues to an arithmetic operator: an arrow or a comparison after `-` is a relation
    /// of its own, and plain prose such as `x->0` and `f: A->B` is a formula.
    #[test]
    fn an_arrow_after_a_minus_is_not_a_compound_assignment() {
        assert_eq!(spans("as x->0 holds"), ["x->0"]);
        assert_eq!(spans("the map f: A->B holds"), ["f: A->B"]);
        assert_eq!(spans("a<=b holds"), ["a<=b"]);
    }

    #[test]
    fn unicode_hyphens_read_as_a_minus_like_the_ascii_hyphen() {
        for hyphen in ['-', '\u{2010}', '\u{2011}'] {
            let equation = format!("x{hyphen}1 = y");
            assert_eq!(spans(&format!("so {equation} holds")), [equation.as_str()]);
        }
    }

    #[test]
    fn should_keep_sentence_punctuation_outside_the_run() {
        assert_eq!(spans("It holds that x = 5. Next sentence."), ["x = 5"]);
    }

    #[test]
    fn should_find_two_runs_in_one_line() {
        assert_eq!(spans("Let x = 5 and y = 6 hold."), ["x = 5", "y = 6"]);
    }

    #[test]
    fn should_keep_arithmetic_signs_without_a_relation_as_prose() {
        assert_eq!(spans("We use C++ and a+b in prose."), Vec::<&str>::new());
        assert_eq!(spans("A well-known e-mail address."), Vec::<&str>::new());
    }

    #[test]
    fn should_keep_a_word_between_operands_as_prose() {
        assert_eq!(spans("The revenue = growth is wrong."), Vec::<&str>::new());
    }

    #[test]
    fn should_wrap_a_compact_equation_with_single_letter_operands() {
        assert_eq!(spans("The identity x=y holds here."), ["x=y"]);
        assert_eq!(spans("Both a+b=c and x=y apply."), ["a+b=c", "x=y"]);
    }

    #[test]
    fn should_keep_a_compact_equation_between_words_as_prose() {
        assert_eq!(spans("The revenue=growth claim is wrong."), Vec::<&str>::new());
        assert_eq!(spans("Call full_join=group_by here."), Vec::<&str>::new());
    }

    #[test]
    fn should_wrap_an_equation_split_at_the_relation() {
        assert_eq!(spans("The identity x= 5 holds here."), ["x= 5"]);
        assert_eq!(spans("The identity x =5 holds here."), ["x =5"]);
    }

    #[test]
    fn should_treat_a_compound_relation_as_one_operator() {
        assert_eq!(spans("Both x==y and a<=b hold."), ["x==y", "a<=b"]);
        assert_eq!(spans("Both x!=y and x\u{2264}y hold."), ["x!=y", "x\u{2264}y"]);
    }

    #[test]
    fn should_reject_a_comparison_with_a_missing_operand() {
        assert_eq!(spans("The guards x== and ==y fail."), Vec::<&str>::new());
        assert_eq!(spans("The guard ==5 fails."), Vec::<&str>::new());
    }

    #[test]
    fn should_keep_snake_case_identifiers_as_prose() {
        assert_eq!(spans("Call full_join and group_by(mpg_round)."), Vec::<&str>::new());
    }

    #[test]
    fn should_wrap_a_bare_superscript_term() {
        assert_eq!(spans("The term r^2 appears often."), ["r^2"]);
    }

    #[test]
    fn should_not_wrap_plain_numbers() {
        assert_eq!(spans("Published in 2026 with 3.5 thousand."), Vec::<&str>::new());
    }

    #[test]
    fn should_not_join_a_run_across_a_line_break() {
        assert_eq!(spans("so x = 1\ny = 2 applies"), ["x = 1", "y = 2"]);
    }

    #[test]
    fn should_wrap_greek_identifiers() {
        assert_eq!(spans("Set \u{03B1} = 0.5 here."), ["\u{03B1} = 0.5"]);
    }

    #[test]
    fn should_leave_a_citation_list_after_a_relation_run_as_prose() {
        assert_eq!(spans("holds for V \u{2265} 2t [45, 48]. See"), ["V \u{2265} 2t"]);
        assert_eq!(spans("lies in x \u{2208} [0, 1] here"), ["x \u{2208} [0, 1]"]);
        assert_eq!(spans("lies in x\u{2208} [0, 1] here"), ["x\u{2208} [0, 1]"]);
        assert_eq!(spans("holds for V\u{2265}2t [45, 48]. See"), ["V\u{2265}2t"]);
    }

    #[test]
    fn should_not_wrap_a_row_of_tick_labels_around_a_relation() {
        assert_eq!(spans("0.45 (a) L = 6 0.40 L = 8"), Vec::<&str>::new());
        assert_eq!(spans("0.40 0.00 0.25 S = 1 0.75 1.00"), Vec::<&str>::new());
    }

    #[test]
    fn should_not_join_two_side_by_side_relations_into_one_equation() {
        assert_eq!(spans("L = 4 L = 200 L = 4"), Vec::<&str>::new());
        assert_eq!(spans("so a = b = c holds"), ["a = b = c"]);
        assert_eq!(spans("so a = b + c = d holds"), ["a = b + c = d"]);
    }

    #[test]
    fn should_keep_a_parameter_list_after_a_separator_as_math() {
        assert_eq!(spans("take x = 1, y = 2 here"), ["x = 1, y = 2"]);
        assert_eq!(
            spans("with \u{03B1}=0.5, \u{03B2}=1 fixed"),
            ["\u{03B1}=0.5, \u{03B2}=1"]
        );
        assert_eq!(spans("set a = 1; b = 2 now"), ["a = 1; b = 2"]);
    }

    #[test]
    fn should_not_read_a_statement_closed_by_a_semicolon_as_math() {
        assert_eq!(spans("int x = 512; int y = 200;"), Vec::<&str>::new());
        assert_eq!(spans("when we say a=w+v; we really mean"), Vec::<&str>::new());
        assert_eq!(spans("std::size_t n = 0;"), Vec::<&str>::new());
        assert_eq!(spans("uint32_t n = 0;"), Vec::<&str>::new());
        assert_eq!(spans("for (int i = 0;"), Vec::<&str>::new());
        assert_eq!(spans("let mut x = 5;"), Vec::<&str>::new());
        // `l1 = 50` reads as math on its own; only the declaration and the semicolon make it code.
        assert_eq!(spans("int l1 = 50 here"), ["l1 = 50"]);
        assert_eq!(spans("int l1 = 50;"), Vec::<&str>::new());
        assert_eq!(spans("so x = 1, then y = 2."), ["x = 1", "y = 2"]);
        assert_eq!(spans("when x < y + 1; and"), ["x < y + 1"]);
    }

    #[test]
    fn should_keep_a_flattened_subscript_equation_a_semicolon_closes_as_math() {
        assert_eq!(spans("where u1 + u2 = 1; hence"), ["u1 + u2 = 1"]);
        assert_eq!(spans("where i1 = 0; and"), ["i1 = 0"]);
    }

    #[test]
    fn should_keep_an_equation_a_semicolon_closes_in_prose_as_math() {
        assert_eq!(spans("we set x = 2k; then"), ["x = 2k"]);
        assert_eq!(spans("where n = m + 1; hence"), ["n = m + 1"]);
        assert_eq!(spans("let x = 1; then"), ["x = 1"]);
        assert_eq!(
            spans("Fix \u{03B1} = 0.05; this is standard. We set x = 2k; then"),
            ["\u{03B1} = 0.05", "x = 2k"]
        );
        // Clauses a semicolon separates are one equation, whether or not one closes the last.
        assert_eq!(spans("set a = 1; b = 2; now"), ["a = 1; b = 2"]);
        assert_eq!(spans("x = 1; y = 2; z = 3;"), ["x = 1; y = 2; z = 3"]);
        let string = spans("the string w = a^n b^n; hence");
        assert!(string.iter().any(|span| span.starts_with("w = ")), "{string:?}");
    }

    #[test]
    fn should_keep_a_coefficient_before_its_term_as_math() {
        assert_eq!(
            spans("burn 2 H2 + O2 \u{2192} 2 H2O fast"),
            ["2 H2 + O2 \u{2192} 2 H2O"]
        );
        assert_eq!(spans("solve 2 x + 3 y = 7 now"), ["2 x + 3 y = 7"]);
    }

    #[test]
    fn should_not_read_a_decimal_tick_label_before_a_variable_as_a_coefficient() {
        assert_eq!(spans("0.35 L = 10"), Vec::<&str>::new());
        assert_eq!(spans("0.50 L = 8"), Vec::<&str>::new());
    }

    #[test]
    fn should_still_reject_a_number_followed_by_a_number() {
        assert_eq!(spans("0.40 0.00 0.25 0.50 S = 1 0.75 1.00 1.25"), Vec::<&str>::new());
    }

    #[test]
    fn should_keep_symbol_valued_relations_as_math() {
        assert_eq!(spans("as x \u{2192} \u{221E} the"), ["x \u{2192} \u{221E}"]);
        assert_eq!(spans("when A \u{222A} B = C holds"), ["A \u{222A} B = C"]);
        assert_eq!(spans("take f(x) = 3 here"), ["f(x) = 3"]);
        assert_eq!(spans("where E = mc^2 holds"), ["E = mc^2"]);
    }

    #[test]
    fn relations_join_operands_accepts_equations_with_symbol_operands() {
        for text in [
            "xy = z",
            "A = \u{221E}",
            "E = mc^2",
            "f(x) = 3",
            "lim x \u{2192} \u{221E}",
            "A \u{222A} B = C",
            "x \u{2208} [0, 1]",
            "\u{2211} x\u{2208}S f(x) \u{2264} \u{221E}",
        ] {
            assert!(relations_join_operands(text), "{text}");
        }
        for text in ["=4.0", "I(\u{221E}", "ED, L=6 ED, L=8 QMC, L=6", "2.0D+04 3.1D+00"] {
            assert!(!relations_join_operands(text), "{text}");
        }
    }
}
