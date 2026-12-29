"""Select the Windows GNU Ruby wrapper features for a release source manifest."""

import argparse
import os
import tomllib
from pathlib import Path

# These gates are available only in some supported release source revisions.
VERSION_SPECIFIC = (
    "static-embeddings",
    "office",
    "paddle-ocr-types",
    "presets",
    "quality",
    "reranker-presets",
    "sparse-embedding-presets",
    "transcription-types",
    "tree-sitter",
    "xml",
)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("required", help="comma-separated required wrapper features")
    parser.add_argument("--github-env", action="store_true", help="export rb-sys arguments to GITHUB_ENV")
    args = parser.parse_args()
    with args.manifest.open("rb") as source:
        declared = tomllib.load(source)["features"]

    required = args.required.split(",")
    missing = sorted(set(required) - declared.keys())
    if missing:
        raise SystemExit(f"Required Windows Ruby wrapper features missing: {', '.join(missing)}")

    features = ",".join(required + [feature for feature in VERSION_SPECIFIC if feature in declared])
    if args.github_env:
        with Path(os.environ["GITHUB_ENV"]).open("a", encoding="utf-8") as environment:
            environment.write(f"RB_SYS_EXTRA_CARGO_ARGS=--no-default-features --features {features}\n")
    else:
        print(features)


if __name__ == "__main__":
    main()
