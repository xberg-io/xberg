# `omnidocbench-native-v1` and `omnidocbench-ocr-v1` cohorts

150 OmniDocBench pages, each run as its original single-page PDF by every PDF competitor (`expected_frameworks`
matches `native-pdf-structured-v1`; markitdown runs only the native cohort, since it rejects every scan), split by
text layer:

| Cohort | Pages | Members | `ocr_enabled` |
| --- | ---: | --- | --- |
| `omnidocbench-native-v1` | 100 | first page has a text layer (`pdftotext -l 1` yields at least 50 non-space characters) | `false` |
| `omnidocbench-ocr-v1` | 50 | no text layer (a scan); `metadata.ocr_language` comes from the page language | `true` |

Each cohort is stratified separately by page attribute `data_source` x `language` x `layout`. Scans map
`english` to `eng`, `simplified_chinese` to `chi_sim`, `traditional_chinese` to `chi_tra` and `en_ch_mixed` to
`chi_sim+eng`; scans in language `other` have no defined script, so they are left out of the OCR cohort. Every
member fixture carries `requires_ocr` and `text_layer_chars`. One lock, `omnidocbench-v1.selection.json`, records
both cohorts: revisions, annotation hash, seed, the text-layer probe and threshold, strata counts, and each
member's class and OCR language.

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
documents. So both cohorts are reference-only, handled like `ocr-xfund-v1`: descriptors live in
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

## Download modes

`scripts/download_omnidocbench.sh [--write-manifest | --verify-only] [TARGET_DIR]`:

- no flag: `hf download` at the pinned revisions (this re-fetches any missing or locally changed file), then
  verify every file against `scripts/data/omnidocbench-sha256.json`.
- `--write-manifest`: `hf download`, check every file against the pinned Hub tree (LFS SHA-256 or Git blob SHA-1),
  then rewrite the manifest. Only for creating or deliberately renewing the pins.
- `--verify-only`: no network and no download; fail on any missing, extra or changed file. Use this to check an
  existing copy.

## Reproduce

Needs poppler's `pdftotext` for the text-layer split.

```bash
tools/benchmark-harness/scripts/download_omnidocbench.sh --verify-only
python3 tools/benchmark-harness/scripts/import_omnidocbench.py \
  tools/benchmark-harness/datasets/omnidocbench . --stratify               # freeze and import
python3 tools/benchmark-harness/scripts/import_omnidocbench.py \
  tools/benchmark-harness/datasets/omnidocbench . --select tools/benchmark-harness/cohorts/omnidocbench-v1.selection.json
cargo run -p benchmark-harness -- run --fixtures tools/benchmark-harness/fixtures-reference \
  --cohort tools/benchmark-harness/cohorts/omnidocbench-native-v1.json --mode single-file --measure-quality
cargo run -p benchmark-harness -- run --fixtures tools/benchmark-harness/fixtures-reference \
  --cohort tools/benchmark-harness/cohorts/omnidocbench-ocr-v1.json --mode single-file --measure-quality --ocr
```

`--stratify` uses seed `20261128`, `--native-target 100`, `--ocr-target 50` and batch size 10. It writes the lock
and both cohort manifests and refuses to change any of them once written. `--select` re-imports exactly the
locked pages and fails if a page's text-layer class or OCR language no longer matches the lock.

## CI cache

The import also writes `test_documents/.reference-ocr-cache/omnidocbench/corpus.lock.fragment.json`. Its
committed copy is `scripts/data/omnidocbench-reference-lock.json`; the SHA-256 of that lock's sorted object list
names the content-addressed object. Publish and verify with:

```bash
scripts/benchmarks/publish-ocr-reference-cache.sh                     # after materializing locally
scripts/ci/benchmarks/validate-cohort-fixtures.py                     # every manifest member and pinned object
tools/benchmark-harness/scripts/reference_cache_manifest.py digest \
  --manifest tools/benchmark-harness/scripts/data/omnidocbench-reference-lock.json
```

`scripts/benchmarks/restore-corpus-cache.sh` restores it from
`gs://xberg-benchmark-corpus/reference-ocr-cache/omnidocbench/v1/<lock_digest>.tar.zst` alongside the
reference corpus cache, and the setup job ships both in the `benchmark-corpus-cache` artifact. The workflow runs
both cohorts markdown/single-file only: the native pages on `baseline` + `layout`, the scans on `auto-ocr` +
`sceptre-ort`. `pymupdf4llm` has no OCR path, so it runs the text-layer cohort only. The native xberg cells are
best-effort because one locked page
(`omnidoc_jiaocaineedrop_chap10_pdf_8_4b61d03c`) has a text layer poppler decodes but xberg's native backend
returns empty; the run pins `MIN_SUCCESS_RATE=0.99` for those cells so the known gap is published rather than
gating the release. The setup resolution check still fails if any page is absent.
