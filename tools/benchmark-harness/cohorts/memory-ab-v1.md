# `memory-ab-v1` cohort

Five PDFs that stress peak RSS: two long documents (214 and 464 pages), two image-heavy documents (62 MB and
57 MB) and one small document with embedded images and tables. `batch_size` is 1, so each document is its own
cold child process and `wait4` `ru_maxrss` is a per-document peak. Run it with `--mode single-file` and
`--require-rusage-max-rss`, which fails the run when any row used sampled or self-reported memory.

The cohort is performance-only for the four `perf_*` members (no ground truth); run it without
`--measure-quality`. `scripts/benchmarks/ab-rss.sh` is the paired A/B driver for two binaries.

Not included, because no fixture exists in the tree: the 55 MB `ground_truth/structured/parsebench/text_content.jsonl`,
`ground_truth/corpus_manifest.json`, a generated ~200k x 20 XLSX and a large PST (only `email/empty.pst` exists).
Generate those locally as untracked files and pass them to `ab-rss.sh` directly.
