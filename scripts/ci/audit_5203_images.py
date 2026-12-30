#!/usr/bin/env python3
"""Compare private image witnesses to reference deficits. Emit only fixed aggregate counters."""
from collections import Counter
import json
from pathlib import Path
import runpy
import subprocess
import sys


def main():
    selector = runpy.run_path(sys.argv[1])
    paths = selector["DOCUMENTS"]
    reference = Path(sys.argv[3])
    if len(paths) != 3 or (reference / "commit.txt").read_text().strip() != selector["REFERENCE"]:
        raise ValueError()
    grader = runpy.run_path("scripts/ci/corpus-baseline.py")
    number_reference = grader["newer_base"](reference)
    if number_reference is None:
        raise ValueError()
    total = Counter()
    for rel in paths:
        lists = grader["lists_in"](reference, rel)
        number_lists = grader["lists_in"](number_reference, rel)
        if lists is None or number_lists is None:
            raise ValueError()
        result = subprocess.run(
            [sys.argv[4]], input=json.dumps(str(Path(sys.argv[2]) / rel)), text=True,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=False,
        )
        if result.returncode:
            raise ValueError()
        document = json.loads(result.stdout)
        parent = document["parent"]
        words = grader["words_of"](parent)
        other = grader["other_readings"](parent)
        numbers = grader["numbers_of"](parent)
        missing_words = Counter(grader["lost_words"](rel, lists.words, words, (lists.other, other), set(), []))
        missing_numbers = Counter(grader["lost_numbers"](
            rel, grader["missing_numbers"](number_lists.numbers, numbers),
            number_lists.numbers, numbers, set(), [],
        ))
        direct_words, child_words, either_words = Counter(), Counter(), Counter()
        direct_numbers, child_numbers, either_numbers = Counter(), Counter(), Counter()
        for image in document["images"]:
            total["images"] += 1
            if image["ambiguous"]:
                total["unpaired_images"] += 1
            dw = grader["words_of"](image["direct"])
            cw = grader["words_of"](image["child"])
            dn = grader["numbers_of"](image["direct"])
            cn = grader["numbers_of"](image["child"])
            total["images_with_word_evidence"] += bool(missing_words & (dw | cw))
            total["images_with_number_evidence"] += bool(missing_numbers & (dn | cn))
            direct_words.update(dw)
            child_words.update(cw)
            either_words.update(dw | cw)
            direct_numbers.update(dn)
            child_numbers.update(cn)
            either_numbers.update(dn | cn)
        for label, missing, direct, child, either in (
            ("word", missing_words, direct_words, child_words, either_words),
            ("number", missing_numbers, direct_numbers, child_numbers, either_numbers),
        ):
            total[label + "_deficit"] += missing.total()
            total[label + "_direct_lexical_support"] += (missing & direct).total()
            total[label + "_child_lexical_support"] += (missing & child).total()
            total[label + "_either_lexical_support"] += (missing & either).total()
            total[label + "_without_lexical_support"] += (missing - either).total()
    labels = (
        "images", "unpaired_images", "images_with_word_evidence", "images_with_number_evidence",
        "word_deficit", "word_direct_lexical_support", "word_child_lexical_support",
        "word_either_lexical_support", "word_without_lexical_support",
        "number_deficit", "number_direct_lexical_support", "number_child_lexical_support",
        "number_either_lexical_support", "number_without_lexical_support",
    )
    print("selected_documents=3")
    for label in labels:
        print(f"{label}={total[label]}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception:
        print("attribution_failed=1")
        sys.exit(1)
