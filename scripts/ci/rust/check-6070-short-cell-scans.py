import argparse
import hashlib
import json
import re
import subprocess
from collections import Counter
from itertools import product
from pathlib import Path


def read_scan(binary: Path, fixture: Path, mode: str) -> tuple[str, int, Counter[int]]:
    record = subprocess.run(
        [
            str(binary.resolve()),
            "extract",
            str(fixture),
            "--format",
            "json",
            "--no-cache",
            "--no-config-discovery",
            "--ocr-mode",
            mode,
        ],
        check=False,
        capture_output=True,
        timeout=180,
    )
    if record.returncode:
        raise RuntimeError(f"cli_exit={record.returncode}")
    payload = json.loads(record.stdout)["result"]
    content, method = payload["content"], payload["extraction_method"]
    if not isinstance(content, str) or method not in ("native", "mixed", "ocr"):
        raise TypeError("nontext content or unknown extraction method")
    return method, content.count("Zephyr bulletin"), Counter(int(token) for token in re.findall(r"\b[0-9]+\b", content))


parser = argparse.ArgumentParser()
parser.add_argument("baseline", type=Path)
parser.add_argument("candidate", type=Path)
parser.add_argument("fixture_dir", type=Path)
args = parser.parse_args()

cases = {
    "table": (1, False, False),
    "table_typed": (1, True, True),
    "unruled_typed": (1, True, True),
    "body_typed": (1, True, True),
    "six_digit_typed": (1001, True, False),
}
binaries = (("baseline", args.baseline), ("candidate", args.candidate))
observed = {}
failures = []
for case, (scale, typed, baseline_misses) in cases.items():
    fixture = args.fixture_dir / f"{case}.pdf"
    print(f"fixture={case} sha256={hashlib.sha256(fixture.read_bytes()).hexdigest()}", flush=True)
    expected = Counter((101 + index * 27) * scale for index in range(32))
    permitted_read = expected.copy()
    if scale == 1:
        permitted_read -= Counter({722: 1})
        permitted_read[122] += 1
    for (revision, binary), mode in product(binaries, ("auto", "force")):
        tag = f"fixture={case} revision={revision} mode={mode}"
        try:
            method, label_count, numbers = read_scan(binary, fixture, mode)
        except RuntimeError as error:
            failures.append(f"{tag} {error}")
            continue
        except (json.JSONDecodeError, KeyError, TypeError, subprocess.TimeoutExpired) as error:
            failures.append(f"{tag} invalid_read={type(error).__name__}")
            continue
        wins = numbers in (expected, permitted_read)
        absent = revision == "baseline" and mode == "auto" and baseline_misses
        route_matches = method == "native" if absent else method in ("ocr", "mixed")
        print(
            f"{tag} method={method} label={label_count} numbers={numbers.total()} "
            f"source_matches={sum((numbers & expected).values())} oracle_ok={wins}",
            flush=True,
        )
        observed[(case, revision, mode)] = (numbers, label_count)
        if label_count != int(typed) or not route_matches or not (not numbers if absent else wins):
            failures.append(tag)

for case, (_scale, _typed, baseline_misses) in cases.items():
    if not baseline_misses and observed.get((case, "candidate", "auto")) != observed.get((case, "baseline", "auto")):
        failures.append(f"fixture={case} established Auto control changed")
    if observed.get((case, "candidate", "force")) != observed.get((case, "baseline", "force")):
        failures.append(f"fixture={case} established Force control changed")
print(f"reads={len(observed)} expected={len(cases) * 4} failed={len(failures)}", flush=True)
if failures or len(observed) != len(cases) * 4:
    raise SystemExit("\n".join(failures))
