"""Count reference losses in one public PDF without emitting content or tokens."""

import importlib.util
import json
import os
import subprocess
import tempfile
from pathlib import Path

FIXTURE = "pdf/tatr.pdf"
ALIAS = "pdf/large.pdf"
REFERENCE = "1c0f457ec35307984aee079fe07e6aa892f68e1f"
CONFIG = "scripts/ci/corpus-baseline/config.json"


def collect(args, root):
    with tempfile.TemporaryDirectory(prefix="5956-cache-", dir=root) as cache:
        env = {**os.environ, "XBERG_CACHE_DIR": cache}
        result = subprocess.run(args, env=env, capture_output=True, timeout=600, check=False)
    if result.returncode or len(result.stdout) > 16 * 1024 * 1024:
        raise ValueError()
    return json.loads(result.stdout)["result"]


def counts_for(missing):
    result = {"single_ascii_letter": 0, "ascii_letters_at_least_three": 0, "other": 0}
    for word, count in missing.items():
        if word.isascii() and word.isalpha() and len(word) == 1:
            result["single_ascii_letter"] += count
        elif word.isascii() and word.isalpha() and len(word) >= 3:
            result["ascii_letters_at_least_three"] += count
        else:
            result["other"] += count
    return result


def main():
    root = Path(os.environ["RUNNER_TEMP"])
    ref = root / "reference"
    spec = importlib.util.spec_from_file_location("pinned_5956_tokenizer", root / "5956-tokenizer.py")
    if spec is None or spec.loader is None:
        raise ValueError()
    check = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(check)
    config = json.loads(Path(CONFIG).read_text(encoding="utf-8"))
    if (
        config["output_format"] != "plain"
        or (ref / "commit.txt").read_text(encoding="utf-8").strip() != REFERENCE
        or check.TOKENIZER_VERSION != 2
        or check.tokenizer_of(ref / "manifest.tsv") != 2
        or check.words_format(ref) != 2
        or check.reference_output_format(ref) != "plain"
    ):
        raise ValueError()

    manifest = check.load_manifest(ref)
    if any(manifest[name]["status"] != "ok" for name in (FIXTURE, ALIAS)):
        raise ValueError()
    want = check.reference_words(ref, FIXTURE)
    other = check.reference_other(ref, FIXTURE)
    ref_alias = check.reference_words(ref, ALIAS)
    alias_other = check.reference_other(ref, ALIAS)
    if not want or not ref_alias:
        raise ValueError()

    base = [
        str(root / "xberg-5956"),
        "extract",
        str(Path("approved-corpus", FIXTURE).resolve()),
        "--config",
        CONFIG,
        "--format",
        "json",
        "--no-cache",
        "--ocr-no-cache",
    ]
    outputs = {}
    for mode, flags in (("stock", []), ("native_only", ["--ocr-mode", "disabled"])):
        result = collect(base + flags, root)
        content = result["content"]
        method = result["extraction_method"]
        used_ocr = bool(result.get("metadata", {}).get("ocr_used"))
        if result["mime_type"] != "application/pdf" or not isinstance(content, str) or not content.strip():
            raise ValueError()
        if method not in ("native", "mixed", "ocr") or (mode == "native_only" and (method != "native" or used_ocr)):
            raise ValueError()

        words = check.words_of(content)
        other_readings = check.other_readings(content)
        if not words:
            raise ValueError()
        losses = check.lost_words(FIXTURE, want, words, (other, other_readings), set(), [])
        outputs[mode] = (content, losses)
        print(
            json.dumps(
                {
                    "fixture": FIXTURE,
                    "route": mode,
                    "method": method,
                    "ocr_used": int(used_ocr),
                    "words": sum(words.values()),
                    "distinct_missing": len(losses),
                    "missing": sum(losses.values()),
                    "missing_classes": counts_for(losses),
                    "integral_glyphs": content.count("\u222b"),
                    "sum_glyphs": content.count("\u2211"),
                    "product_glyphs": content.count("\u220f"),
                    "integral_commands": content.count(r"\int"),
                    "sum_commands": content.count(r"\sum"),
                    "product_commands": content.count(r"\prod"),
                    "rotated_arxiv_identifier_occurrences": content.count("arXiv:2110.00061v3"),
                }
            ),
            flush=True,
        )
    (stock, stock_losses), (native, native_losses) = (outputs["stock"], outputs["native_only"])
    print(
        json.dumps(
            {
                "selected_byte_distinct_fixtures": 1,
                "public_reads": len(outputs),
                "reference_alias_words_equal": want == ref_alias,
                "reference_alias_alternate_readings_equal": other == alias_other,
                "stock_native_plain_equal": stock == native,
                "stock_native_missing_multisets_equal": stock_losses == native_losses,
            }
        ),
        flush=True,
    )


if __name__ == "__main__":
    try:
        main()
    except (AttributeError, LookupError, OSError, TypeError, ValueError, subprocess.TimeoutExpired):
        raise SystemExit("Pinned PDF or reference attribution did not complete") from None
