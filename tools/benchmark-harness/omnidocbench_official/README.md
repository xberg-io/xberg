# OmniDocBench official evaluation

Scores harness outputs with OmniDocBench's own end-to-end evaluator, so the numbers are the ones its
leaderboard reports: text `Edit_dist`, table TEDS / TEDS-S and `Edit_dist`, display-formula `Edit_dist`
and reading-order `Edit_dist`. CDM, the formula metric that renders LaTeX, is not run: it needs TeX Live,
Ghostscript and ImageMagick. The harness's own Rust ports (`table_teds`, `formula_edit_distance_hungarian`,
...) stay as fast per-fixture diagnostics; this package is the reference.

Evaluator: [opendatalab/OmniDocBench at `baf13e5`](https://github.com/opendatalab/OmniDocBench/tree/baf13e5a009cb3bc7400ab7891b6a05d7fd330b7),
Apache-2.0, the revision pinned in `scripts/data/omnidocbench-upstream.json` and recorded in the selection lock.
Ground truth: the pinned `OmniDocBench.json`, restricted to the pages of `cohorts/omnidocbench-v1.selection.json`.

## Private data

The dataset is research-only and its pages are third-party documents (see `cohorts/omnidocbench-v1.md`).
The ground-truth subset, the predictions and the evaluator output all derive from it. Every command refuses
an output path inside a Git checkout unless Git ignores it, and every output directory must be absent or
empty. Keep the ground truth in the gitignored `test_documents/.reference-ocr-cache/` and everything else
outside the checkout. Never commit or publish any of it; only aggregate numbers may leave the machine.

## Pipeline

1. `run --save-extractions DIR` (harness) writes every output and `DIR/extractions.json`. Run Markdown output.
   Each cohort can be its own run with its own directory.
2. `prepare` checks `OmniDocBench.json` against the pinned SHA-256 and the selection lock, then writes
   `ground_truth.json` (the selected annotation pages, unchanged), `pages.json` (page id, fixture, image
   name, prediction file name) and `prepared.json`. Only single-page documents are accepted, which is every
   page of the frozen selection.
3. `predict` writes `<framework>/<image stem>.md` per page, the name the evaluator looks up first. A failed
   extraction becomes an empty file, which the evaluator scores like a missing prediction, and is counted.
   A page that no run extracted is an error.
4. `evaluate` checks that the evaluator checkout is clean at the pinned revision and that its environment
   has exactly the versions of `requirements.in`. It then runs `pdf_validation.py --config` once per framework.
   The config is upstream `configs/end2end.yaml` without CDM. Each run has its own working directory, gets
   offline Hugging Face settings and a scrubbed environment, and logs to `evaluator.log`. Finally it imports
   `result/*` into `omnidocbench-official.json`.
5. `consolidate --omnidocbench-official omnidocbench-official.json` (harness) embeds that file as
   `omnidocbench_official` in `aggregated.json`, keyed per framework (see `SCHEMA.md`).

A metric with no sample (the evaluator's `NaN`) is `null`, never 0.

## Environment

The evaluator requires Python `>=3.10,<3.12`. `requirements.in` holds the exact pins of upstream's
`pyproject.toml`. Lock them with hashes:

```sh
uv pip compile tools/benchmark-harness/omnidocbench_official/requirements.in \
  --python-version 3.10 --generate-hashes --no-header \
  --output-file tools/benchmark-harness/omnidocbench_official/requirements.lock
```

Then create the environment from the lock:

```sh
uv venv /external/omnidocbench-env --python 3.10
uv pip sync --python /external/omnidocbench-env/bin/python --require-hashes \
  tools/benchmark-harness/omnidocbench_official/requirements.lock
git clone https://github.com/opendatalab/OmniDocBench /external/OmniDocBench
git -C /external/OmniDocBench checkout baf13e5a009cb3bc7400ab7891b6a05d7fd330b7
```

The pins are upstream's, including `lxml==4.9.1`, which has published advisories. The evaluator only parses
local ground truth and harness output.

## Controls

```sh
python3 -m unittest tools/benchmark-harness/tests/test_omnidocbench_official.py
```

They use synthetic inputs and check only the writers and the result import. They never run the evaluator
and establish nothing about extraction quality.
