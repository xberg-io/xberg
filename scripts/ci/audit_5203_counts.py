#!/usr/bin/env python3
"""Run the private selector through a count-only stage probe. Never print input or child output on error."""
import json
from pathlib import Path
import runpy
import subprocess
import sys

LABELS = (
    "parse_failed", "parsed", "attachments", "nonempty_payloads", "image_types",
    "direct_attempts", "direct_ok", "direct_nonblank", "direct_errors",
    "attachment_warnings", "image_children", "nonblank_image_children",
    "direct_child_word_overlap", "direct_child_numeric_overlap", "parent_assembled",
    "child_parent_word_overlap", "child_parent_numeric_overlap",
    "direct_parent_word_overlap", "direct_parent_numeric_overlap", "assembly_failed",
    "direct_tokens", "child_tokens",
)


def main():
    try:
        # The existing selector is loaded privately. Its values are never printed.
        paths = runpy.run_path(sys.argv[1])["DOCUMENTS"]
        if len(paths) != 3:
            return 1
        root = Path(sys.argv[2])
        selected = [str(root / p) for p in paths]
        if not all(Path(p).is_file() for p in selected):
            print("preflight_failed=1")
            return 1
        result = subprocess.run(
            [sys.argv[3]], input=json.dumps(selected), text=True,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=False,
        )
        if result.returncode:
            print("probe_failed=1")
            return 1
        counts = json.loads(result.stdout)
        if not isinstance(counts, list) or len(counts) != len(LABELS) or not all(
            type(n) is int and n >= 0 for n in counts
        ):
            print("invalid_probe_output=1")
            return 1
        print("selected_documents=3")
        for label, count in zip(LABELS, counts):
            print(f"{label}={count}")
        return int(counts[0] != 0 or counts[19] != 0)
    except Exception:
        print("wrapper_failed=1")
        return 1


if __name__ == "__main__":
    sys.exit(main())
