from pathlib import Path
import re
import sys

pattern = re.compile(r"proof6235 meiji case=(05|15) profile=(default|vertical) expected=([0-9]{1,5}) produced=([0-9]{1,5}) matched=([0-9]{1,5})")
selector = "pinned_meiji_pages_report_multiset_character_counts"
expected_keys = {(case, profile) for case in ("05", "15") for profile in ("default", "vertical")}


def load(path):
    text = Path(path).read_text(errors="replace")
    if text.splitlines().count("running 1 test") != 1 or text.splitlines().count(f"test {selector} ... ok") != 1 or not re.search(
        r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", text, re.M
    ):
        sys.exit("proof6235 meiji named_execution_invalid=1")
    rows = {}
    for line in text.splitlines():
        if line.startswith("proof6235 meiji"):
            match = pattern.fullmatch(line)
            if match is None or match.groups()[:2] in rows:
                sys.exit("proof6235 meiji invalid_scalar_row=1")
            rows[match.groups()[:2]] = tuple(map(int, match.groups()[2:]))
    if set(rows) != expected_keys:
        sys.exit("proof6235 meiji case_inventory_invalid=1")
    return rows


stock, product = (load(path) for path in sys.argv[1:])
for case, profile in sorted(expected_keys):
    expected, stock_size, before = stock[case, profile]
    expected_after, product_size, after = product[case, profile]
    if expected != expected_after or not (0 < before <= min(expected, stock_size) and 0 < after <= min(expected, product_size)):
        sys.exit("proof6235 meiji score_accounting_invalid=1")
    print(f"proof6235 meiji case={case} profile={profile} expected={expected} stock={before} product={after} delta={after - before}")
print("proof6235 meiji qualified_comparisons=4 metric=alphanumeric_character_multiset")
