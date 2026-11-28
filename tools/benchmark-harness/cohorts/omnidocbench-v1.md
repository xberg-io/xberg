# `omnidocbench-v1` cohort

150 OmniDocBench pages, stratified by page attribute `data_source` x `language` x `layout`, each run as its
original single-page PDF by every PDF competitor (`expected_frameworks` matches `native-pdf-structured-v1`).

## Sources

- Annotations: [`opendatalab/OmniDocBench`](https://huggingface.co/datasets/opendatalab/OmniDocBench) v1.6,
  revision `aa1ee96d106dbe53d0ae59474d75c6e6d9b53fec`, `OmniDocBench.json` (1651 pages).
- PDFs: `ori_pdfs/` at revision `f5f559bddf50e36f7f9899d842d0006f13ce8afc`, the last revision before v1.5 deleted
  the PDFs. Its 981 single-page PDFs all match a v1.6 page by image stem; only those pages are eligible.
- Ground-truth rules: upstream `src/dataset/end2end_dataset.py` at evaluator revision
  `baf13e5a009cb3bc7400ab7891b6a05d7fd330b7`.

Pins and licence notes: `scripts/data/omnidocbench-upstream.json`. File checksums: `scripts/data/omnidocbench-sha256.json`.

## Licence and storage

The dataset card names no licence and restricts use to research, not commercial use; the pages are third-party
documents. So the cohort is reference-only, handled like `ocr-xfund-v1`: descriptors live in
`fixtures-reference/omnidocbench/` with `metadata.opt_in`, and PDFs and ground truth live in the gitignored
`test_documents/.reference-ocr-cache/omnidocbench/`, published only to the private `gs://xberg-benchmark-corpus`
bucket. Never commit a page, PDF or ground-truth file.

## Ground truth

- `.md` / `.txt`: the categories upstream end2end scores (`text_block`, `title`, `code_txt`, `code_txt_caption`,
  `reference`, `table`, `equation_isolated`), ordered by the annotation `order`, `truncated` blocks merged.
- Titles: OmniDocBench gives no heading level, so every title is `##` (`metadata.heading_levels: "unannotated"`).
- Tables: a span-aware GFM grid in `.md`, the source HTML in `.html`, and spans kept in `.structural.json`.
- Display formulas: `$$...$$` in `.md` and LaTeX in `.formulas.json`.
- `.ignorable.json`: the blocks upstream matches but does not score (headers, footers, page numbers, page footnotes,
  captions, table/figure footnotes, formula numbers), with `furniture: true` for headers, footers, page numbers and
  page footnotes.
- `.layout.json`: every original annotation, bound to the PDF and annotation hashes.

## Reproduce

```bash
tools/benchmark-harness/scripts/download_omnidocbench.sh --write-manifest   # first time only
tools/benchmark-harness/scripts/download_omnidocbench.sh                    # later: verify against the manifest
python3 tools/benchmark-harness/scripts/import_omnidocbench.py \
  tools/benchmark-harness/datasets/omnidocbench . --stratify               # freeze and import
python3 tools/benchmark-harness/scripts/import_omnidocbench.py \
  tools/benchmark-harness/datasets/omnidocbench . --select tools/benchmark-harness/cohorts/omnidocbench-v1.selection.json
cargo run -p benchmark-harness -- run \
  --fixtures tools/benchmark-harness/fixtures-reference \
  --cohort tools/benchmark-harness/cohorts/omnidocbench-v1.json --mode single-file --measure-quality
```

`--stratify` uses seed `20261128`, 150 pages and batch size 10. It writes `omnidocbench-v1.selection.json`
(revisions, annotation hash, strata counts, members) and `omnidocbench-v1.json`, and refuses to change either once
written.
