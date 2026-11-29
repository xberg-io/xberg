r"""Excel number-format rendering for office_gt: a cell's value as Excel displays it.

Format codes follow ECMA-376 Part 1, 18.8.31 (numFmts) and Excel's format-code syntax: up to four
`;`-separated sections (positive; negative; zero; text) or bracketed conditions, `0 # ?` digit
placeholders, `.` and `,` (grouping, or a trailing `,` scaling by 1000), `%`, `E+00` scientific,
`# ?/?` fractions, `@` text, quoted and `\`-escaped literals, `_x` spacing, `[$sym-lcid]` currency,
and dates and times (`y m d h s`, `AM/PM`, `A/P`, elapsed `[h] [mm] [ss]`, fractional seconds).

Not rendered (they fall back to General or are dropped): `*x` fill repetition (the fill character is
omitted), colors (no text), DBNum/locale digit-system modifiers, `B1`/`B2` and `e`/`g` calendar codes,
and locale variation of built-in formats, which renders in en-US. Built-in format 14 and the system
long-date `[$-F800]` and time `[$-F400]` codes are rendered with en-US patterns.
"""

from __future__ import annotations

import datetime as dt
import math
import re
from decimal import ROUND_HALF_UP, Decimal, localcontext
from fractions import Fraction
from typing import Any

_MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September"]
_MONTHS += ["October", "November", "December"]
_DAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"]
_EPOCH_1900 = dt.datetime(1899, 12, 30)  # noqa: DTZ001
_EPOCH_1904 = dt.datetime(1904, 1, 1)  # noqa: DTZ001
_LOCALE_PATTERNS = {"F800": "dddd, mmmm d, yyyy", "F400": "h:mm:ss AM/PM"}
_BUILTIN_EN_US = {14: "m/d/yyyy", 22: "m/d/yyyy h:mm"}
_MAX_SERIAL = 2958466
_CONDITION = re.compile(r"^(<=|>=|<>|<|>|=)\s*(-?\d+(?:\.\d+)?)$")


def general(value: float) -> str:
    """Excel's General format in a default-width column: up to 11 characters, else scientific."""
    if isinstance(value, int) and abs(value) < 10**11:
        return str(value)
    value = float(value)
    if value == 0:
        return "0"
    magnitude = abs(value)
    if magnitude >= 1e11 or magnitude < 1e-9:
        mantissa, exponent = f"{value:.5E}".split("E")
        mantissa = mantissa.rstrip("0").rstrip(".")
        return f"{mantissa}E{exponent[0]}{exponent[1:].lstrip('0').rjust(2, '0')}"
    whole_digits = len(str(int(magnitude))) if magnitude >= 1 else 1
    text = f"{magnitude:.{max(0, 10 - whole_digits)}f}".rstrip("0").rstrip(".")
    if text in {"", "0"}:
        mantissa, exponent = f"{value:.5E}".split("E")
        return f"{mantissa.rstrip('0').rstrip('.')}E{exponent[0]}{exponent[1:].rjust(2, '0')}"
    return ("-" if value < 0 else "") + text


def split_sections(code: str) -> list[str]:
    """`;`-separated sections, ignoring `;` inside quotes, brackets or after a backslash."""
    sections, current, quoted, bracket, escaped = [], [], False, False, False
    for char in code:
        if escaped:
            current.append(char)
            escaped = False
            continue
        if char == "\\" and not quoted:
            escaped = True
        elif char == '"':
            quoted = not quoted
        elif char == "[" and not quoted:
            bracket = True
        elif char == "]" and not quoted:
            bracket = False
        elif char == ";" and not quoted and not bracket:
            sections.append("".join(current))
            current = []
            continue
        current.append(char)
    sections.append("".join(current))
    return sections


def _bracket(content: str) -> tuple | None:
    lowered = content.lower()
    if lowered in {"h", "hh", "m", "mm", "s", "ss"} or re.fullmatch(r"h+|m+|s+", lowered):
        return ("elapsed", lowered[0], len(lowered))
    condition = _CONDITION.match(content.strip())
    if condition:
        return ("cond", condition.group(1), float(condition.group(2)))
    if content.startswith("$"):
        symbol, _, locale = content[1:].partition("-")
        if locale.upper() in _LOCALE_PATTERNS:
            return ("locale", locale.upper())
        return ("lit", symbol) if symbol else None
    return None


def tokenize(section: str) -> list[tuple]:
    """Tokens of one format section."""
    tokens: list[tuple] = []
    index = 0
    while index < len(section):
        char = section[index]
        rest = section[index:]
        if char == '"':
            end = section.find('"', index + 1)
            end = len(section) if end < 0 else end
            tokens.append(("lit", section[index + 1 : end]))
            index = end + 1
            continue
        if char == "\\" and index + 1 < len(section):
            tokens.append(("lit", section[index + 1]))
            index += 2
            continue
        if char == "_":
            tokens.append(("lit", " "))
            index += 2
            continue
        if char == "*":
            index += 2
            continue
        if char == "[":
            end = section.find("]", index)
            end = len(section) if end < 0 else end
            token = _bracket(section[index + 1 : end])
            if token:
                tokens.append(token)
            index = end + 1
            continue
        if rest[:7].lower() == "general":
            tokens.append(("general",))
            index += 7
            continue
        if rest[:5].upper() == "AM/PM" or rest[:3].upper() == "A/P":
            length = 5 if rest[:5].upper() == "AM/PM" else 3
            tokens.append(("ampm", rest[:length]))
            index += length
            continue
        lowered = char.lower()
        if lowered in "ymdhs":
            run = len(re.match(rf"[{lowered}{lowered.upper()}]+", rest).group(0))
            tokens.append(("date", lowered, run))
            index += run
            continue
        if char in "Ee" and index + 1 < len(section) and section[index + 1] in "+-":
            tokens.append(("exp", section[index + 1]))
            index += 2
            continue
        kinds = {"0": "digit", "#": "digit", "?": "digit", ".": "point", ",": "comma", "%": "percent", "/": "slash"}
        if char in kinds:
            tokens.append((kinds[char], char))
        elif char == "@":
            tokens.append(("text",))
        else:
            tokens.append(("lit", char))
        index += 1
    return tokens


def _is_date(tokens: list[tuple]) -> bool:
    return any(token[0] in {"date", "elapsed", "ampm", "locale"} for token in tokens)


def _decimal(value: Any) -> Decimal:
    """A cell number as an exact decimal of its shortest repr, so scaling adds no binary-float error."""
    return value if isinstance(value, Decimal) else Decimal(repr(value) if isinstance(value, float) else str(value))


def _round(value: Any, places: int) -> Decimal:
    with localcontext() as context:
        context.prec = 400
        return _decimal(value).quantize(Decimal(1).scaleb(-places), rounding=ROUND_HALF_UP)


def _place_integer(zone: list[tuple], digits: str) -> str:
    """Fill the integer zone's placeholders right to left; the leftmost takes the remaining digits."""
    placeholders = [i for i, token in enumerate(zone) if token[0] == "digit"]
    out: list[str] = []
    remaining = digits
    for index in range(len(zone) - 1, -1, -1):
        token = zone[index]
        if token[0] != "digit":
            out.append(token[1] if token[0] == "lit" else "")
            continue
        if placeholders and index == placeholders[0] and remaining:
            out.append(remaining)
            remaining = ""
        elif remaining:
            out.append(remaining[-1])
            remaining = remaining[:-1]
        else:
            out.append({"0": "0", "?": " "}.get(token[1], ""))
    return "".join(reversed(out))


def _place_fraction(zone: list[tuple], digits: str) -> str:
    placeholders = [token[1] for token in zone if token[0] == "digit"]
    chars = list(digits.ljust(len(placeholders), "0"))
    for position in range(len(placeholders) - 1, -1, -1):
        if chars[position] != "0" or placeholders[position] == "0":
            break
        chars[position] = " " if placeholders[position] == "?" else ""
    out, cursor = [], 0
    for token in zone:
        if token[0] == "digit":
            out.append(chars[cursor])
            cursor += 1
        elif token[0] == "lit":
            out.append(token[1])
    return "".join(out)


def _zones(tokens: list[tuple]) -> tuple[list[tuple], list[tuple], list[tuple], bool, int, bool]:
    """(integer zone, fraction zone, exponent zone, has point, thousands scale, grouping)."""
    point = next((i for i, t in enumerate(tokens) if t[0] == "point"), None)
    exp = next((i for i, t in enumerate(tokens) if t[0] == "exp"), None)
    end = exp if exp is not None else len(tokens)
    integer = tokens[: point if point is not None else end]
    fraction = tokens[point + 1 : end] if point is not None else []
    exponent = tokens[exp:] if exp is not None else []
    digit_positions = [i for i, t in enumerate(integer) if t[0] == "digit"]
    last_digit = digit_positions[-1] if digit_positions else -1
    grouping = any(t[0] == "comma" and i < last_digit for i, t in enumerate(integer))
    scale = sum(1 for i, t in enumerate(integer) if t[0] == "comma" and i > last_digit)
    scale += sum(1 for t in fraction if t[0] == "comma")
    integer = [t for t in integer if t[0] != "comma"]
    fraction = [t for t in fraction if t[0] != "comma"]
    return integer, fraction, exponent, point is not None, scale, grouping


def _format_fraction(value: Decimal, tokens: list[tuple]) -> str:
    slash = next(i for i, t in enumerate(tokens) if t[0] == "slash")
    before, after = tokens[:slash], tokens[slash + 1 :]
    numerator_start = slash
    while numerator_start > 0 and before[numerator_start - 1][0] == "digit":
        numerator_start -= 1
    whole_places = [t[1] for t in before[:numerator_start] if t[0] == "digit"]
    fixed = "".join(t[1] for t in after if t[0] == "lit" and t[1].isdigit())
    den_places = sum(1 for t in after if t[0] == "digit")
    whole = int(value) if whole_places else 0
    rest = value - whole
    if fixed:
        denominator = int(fixed)
        numerator = int(_round(rest * denominator, 0))
    else:
        approx = Fraction(rest).limit_denominator(max(1, 10 ** max(den_places, 1) - 1))
        numerator, denominator = approx.numerator, approx.denominator
    if numerator == denominator:
        whole, numerator = whole + 1, 0
    show_whole = bool(whole) or "0" in whole_places
    if numerator == 0:
        return str(whole) if whole_places or whole else "0"
    prefix = f"{whole} " if whole_places and show_whole else ""
    return f"{prefix}{numerator}/{denominator}"


def _format_scientific(value: Decimal, integer: list[tuple], fraction: list[tuple], exponent: list[tuple]) -> str:
    int_places = [t[1] for t in integer if t[0] == "digit"] or ["0"]
    frac_places = sum(1 for t in fraction if t[0] == "digit")
    engineering = len(int_places) > 1 and int_places[0] == "#"
    leading = max(int_places.count("0"), 1)
    if value == 0:
        power = 0
    elif engineering:
        power = value.adjusted() // len(int_places) * len(int_places)
    else:
        power = value.adjusted() - leading + 1
    mantissa = _round(value.scaleb(-power), frac_places)
    if not engineering and mantissa >= 10**leading:
        power += 1
        mantissa = _round(value.scaleb(-power), frac_places)
    whole, _, decimals = f"{mantissa:f}".partition(".")
    text = _place_integer(integer, "" if whole == "0" and "0" not in int_places else whole)
    if fraction or any(t[0] == "point" for t in exponent):
        text += "." + _place_fraction(fraction, decimals)
    sign = exponent[0][1]
    exp_digits = max(sum(1 for t in exponent if t[0] == "digit" and t[1] == "0"), 1)
    marker = "-" if power < 0 else ("+" if sign == "+" else "")
    tail = "".join(t[1] for t in exponent[1:] if t[0] == "lit")
    return f"{text}E{marker}{abs(power):0{exp_digits}d}{tail}"


def _grouped_integer(integer: list[tuple], digits: str) -> str:
    """The integer zone with thousands separators: digits padded to the `0` placeholders, then grouped."""
    zeros = sum(1 for t in integer if t == ("digit", "0"))
    padded = digits.rjust(zeros, "0")
    number = ",".join(reversed([padded[max(0, i - 3) : i] for i in range(len(padded), 0, -3)]))
    first = next(i for i, t in enumerate(integer) if t[0] == "digit")
    last = max(i for i, t in enumerate(integer) if t[0] == "digit")
    lead = "".join(t[1] for t in integer[:first] if t[0] == "lit")
    trail = "".join(t[1] for t in integer[last + 1 :] if t[0] == "lit")
    return lead + number + trail


def format_number(value: Any, tokens: list[tuple]) -> str:
    """A non-negative number in one non-date section."""
    if any(t[0] == "general" for t in tokens):
        return "".join(general(value) if t[0] == "general" else t[1] if t[0] == "lit" else "" for t in tokens)
    if not any(t[0] == "digit" for t in tokens):
        return "".join(t[1] for t in tokens if t[0] == "lit")
    number = _decimal(value).scaleb(2 * sum(1 for t in tokens if t[0] == "percent"))
    if any(t[0] == "slash" for t in tokens):
        return _format_fraction(number, tokens)
    tokens = [("lit", "%") if t[0] == "percent" else t for t in tokens]
    integer, fraction, exponent, has_point, scale, grouping = _zones(tokens)
    number = number.scaleb(-3 * scale)
    if exponent:
        return _format_scientific(number, integer, fraction, exponent)
    places = sum(1 for t in fraction if t[0] == "digit")
    whole, _, decimals = f"{_round(number, places):f}".partition(".")
    digits = "" if whole == "0" else whole
    if grouping:
        text = _grouped_integer(integer, digits)
    elif any(t[0] == "digit" for t in integer):
        text = _place_integer(integer, digits)
    else:
        text = "".join(t[1] for t in integer if t[0] == "lit") + digits
    if has_point:
        text += "." + _place_fraction(fraction, decimals)
    return text


def _to_datetime(value: Any, epoch: dt.datetime) -> tuple[dt.datetime, float]:
    """(datetime, serial days) for a date-like or numeric cell value."""
    if isinstance(value, dt.datetime):
        return value, (value - epoch).total_seconds() / 86400
    if isinstance(value, dt.date):
        moment = dt.datetime(value.year, value.month, value.day)  # noqa: DTZ001
        return moment, (moment - epoch).total_seconds() / 86400
    if isinstance(value, dt.time):
        seconds = value.hour * 3600 + value.minute * 60 + value.second + value.microsecond / 1e6
        return epoch + dt.timedelta(seconds=seconds), seconds / 86400
    if isinstance(value, dt.timedelta):
        return epoch + value, value.total_seconds() / 86400
    serial = float(value)
    if not 0 <= serial < _MAX_SERIAL:
        raise ValueError(f"serial {serial} is outside Excel's date range")
    if epoch == _EPOCH_1900 and serial < 61:
        # Excel's 1900 system counts a 29 February 1900 that does not exist, so serials 1-60 sit one day
        # later than plain day arithmetic; serial 60 itself has no real date and renders as 28 February.
        # The adjustment applies to the day number only: a time-only serial such as 0.75 is 18:00. ~keep
        day = math.floor(serial)
        return _EPOCH_1900 + dt.timedelta(days=max(day, 1) + (1 if day < 60 else 0) + serial - day), serial
    return epoch + dt.timedelta(days=serial), serial


def _minute_positions(tokens: list[tuple]) -> set[int]:
    dated = [(i, t) for i, t in enumerate(tokens) if t[0] in {"date", "elapsed"}]
    minutes = set()
    for position, (index, token) in enumerate(dated):
        if token[0] != "date" or token[1] != "m":
            continue
        previous = dated[position - 1][1] if position else None
        following = dated[position + 1][1] if position + 1 < len(dated) else None
        if (previous and previous[1] == "h") or (following and following[1] == "s"):
            minutes.add(index)
    return minutes


def format_date(value: Any, tokens: list[tuple], epoch: dt.datetime) -> str:
    """A date, time or elapsed duration in one date section."""
    locale = next((t[1] for t in tokens if t[0] == "locale"), None)
    if locale:
        tokens = tokenize(_LOCALE_PATTERNS[locale])
    moment, serial = _to_datetime(value, epoch)
    subsecond = next((t[1] for t in tokens if t[0] == "subsec"), 0)
    # Round once, to the shown precision, so a carry reaches seconds, minutes and elapsed units alike. ~keep
    step = 10 ** (6 - subsecond)
    shift = (moment.microsecond + step // 2) // step * step - moment.microsecond
    moment += dt.timedelta(microseconds=shift)
    elapsed_seconds = round(serial * 86400 * 10**subsecond) / 10**subsecond
    twelve = any(t[0] == "ampm" for t in tokens)
    minutes = _minute_positions(tokens)
    out = []
    for index, token in enumerate(tokens):
        kind = token[0]
        if kind in {"lit", "comma", "slash", "percent", "digit"}:
            out.append(token[1])
        elif kind == "subsec":
            out.append("." + f"{moment.microsecond:06d}"[: token[1]])
        elif kind == "ampm":
            upper = token[1][0].isupper()
            text = ("AM" if moment.hour < 12 else "PM") if len(token[1]) == 5 else ("A" if moment.hour < 12 else "P")
            out.append(text if upper else text.lower())
        elif kind == "elapsed":
            total = elapsed_seconds / {"h": 3600, "m": 60, "s": 1}[token[1]]
            out.append(f"{math.floor(total):0{token[2]}d}")
        elif kind == "date":
            out.append(_date_part(moment, token[1], token[2], index in minutes, twelve))
        elif kind == "general":
            out.append(general(serial))
    return "".join(out)


def _date_part(moment: dt.datetime, letter: str, length: int, minute: bool, twelve: bool) -> str:
    if letter == "y":
        return f"{moment.year % 100:02d}" if length <= 2 else str(moment.year)
    if letter == "m" and minute:
        return f"{moment.minute:02d}" if length >= 2 else str(moment.minute)
    if letter == "m":
        if length >= 5:
            return _MONTHS[moment.month - 1][0]
        if length == 4:
            return _MONTHS[moment.month - 1]
        if length == 3:
            return _MONTHS[moment.month - 1][:3]
        return f"{moment.month:02d}" if length == 2 else str(moment.month)
    if letter == "d":
        if length >= 4:
            return _DAYS[moment.weekday()]
        if length == 3:
            return _DAYS[moment.weekday()][:3]
        return f"{moment.day:02d}" if length == 2 else str(moment.day)
    if letter == "h":
        hour = (moment.hour % 12 or 12) if twelve else moment.hour
        return f"{hour:02d}" if length >= 2 else str(hour)
    return f"{moment.second:02d}" if length >= 2 else str(moment.second)


def _matches(condition: tuple, value: float) -> bool:
    _, operator, bound = condition
    return {
        "<": value < bound,
        "<=": value <= bound,
        ">": value > bound,
        ">=": value >= bound,
        "=": value == bound,
        "<>": value != bound,
    }[operator]


def _choose(sections: list[list[tuple]], value: float) -> tuple[list[tuple], bool]:
    """(section, show a minus sign) for a number."""
    conditions = [next((t for t in s if t[0] == "cond"), None) for s in sections]
    if any(conditions):
        for section, condition in zip(sections, conditions, strict=True):
            if condition and _matches(condition, value):
                return section, False
        rest = [s for s, c in zip(sections, conditions, strict=True) if not c and not _is_text(s)]
        return (rest[0] if rest else sections[-1]), value < 0
    numeric = [s for s in sections if not _is_text(s)] or sections
    if value < 0 and len(numeric) >= 2:
        return numeric[1], False
    if value == 0 and len(numeric) >= 3:
        return numeric[2], False
    return numeric[0], value < 0


def _is_text(tokens: list[tuple]) -> bool:
    return any(t[0] == "text" for t in tokens)


def _date_tokens(tokens: list[tuple]) -> list[tuple]:
    """Mark the `.0`, `.00` after seconds as fractional seconds rather than a decimal point."""
    out: list[tuple] = []
    index = 0
    while index < len(tokens):
        token = tokens[index]
        index += 1
        if token[0] != "point":
            out.append(token)
            continue
        run = 0
        while index < len(tokens) and tokens[index][0] == "digit":
            run += 1
            index += 1
        out.append(("subsec", run) if run else ("lit", "."))
    return out


def format_value(value: Any, code: str | None, *, date1904: bool = False, builtin_id: int | None = None) -> str:
    """`value` as Excel displays it under number format `code`."""
    epoch = _EPOCH_1904 if date1904 else _EPOCH_1900
    if value is None:
        return ""
    if isinstance(value, bool):
        return "TRUE" if value else "FALSE"
    code = _BUILTIN_EN_US.get(builtin_id, code) if builtin_id is not None else code
    code = code or "General"
    sections = [tokenize(s) for s in split_sections(code)]
    if isinstance(value, str):
        text_section = next((s for s in sections if _is_text(s)), None)
        if text_section is None:
            return value
        return "".join(value if t[0] == "text" else t[1] if t[0] == "lit" else "" for t in text_section)
    is_temporal = isinstance(value, (dt.datetime, dt.date, dt.time, dt.timedelta))
    if is_temporal or any(_is_date(s) for s in sections):
        section = next((s for s in sections if _is_date(s)), None)
        if section is None:
            return _temporal_fallback(value)
        try:
            return format_date(value, _date_tokens(section), epoch).strip()
        except (OverflowError, ValueError):
            return general(value) if isinstance(value, (int, float)) else _temporal_fallback(value)
    number = float(value) if not isinstance(value, int) else value
    section, signed = _choose(sections, number)
    if not section:
        return ""
    if _is_text(section):
        return general(number)
    text = format_number(abs(number), section)
    if signed and text.strip() and any(t[0] in {"digit", "general"} for t in section):
        text = "-" + text
    return text.strip()


def _temporal_fallback(value: Any) -> str:
    if isinstance(value, dt.datetime):
        return value.date().isoformat() if value.time() == dt.time() else value.isoformat(sep=" ")
    if isinstance(value, dt.timedelta):
        return str(value)
    return value.isoformat()
