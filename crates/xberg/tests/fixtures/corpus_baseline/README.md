# Corpus word check

The workflow `ci-corpus-baseline.yaml` reads every test document in `test_documents` whole with the release CLI. It reads the tracked files and the objects of `corpus.lock.json`, without the repository tooling listed in `scripts/ci/corpus-baseline/tooling.json`. A lost word in any document fails the run, unless the ledger names that loss.

No word list is stored in the repository. The reference is the newest live artifact `corpus-words` from main.

## When CI runs

The workflow runs nightly and on a manual dispatch from main, in two shards. It has no pull request trigger and no push trigger.
Each run downloads that artifact and compares its new lists with it. The newest artifact wins, so a rebaseline run becomes the reference. A manual check run uploads nothing, so it is never the reference.
Only the nightly run and a manual run with the `rebaseline` input upload lists. The artifact holds the commit in `commit.txt`, and it expires after 90 days.
A `rebaseline` run compares nothing: it judges its lists against the floors alone and publishes them as the new reference.
If no live artifact exists, because none was published or every one expired, the run compares nothing and judges its lists against the floors alone. It prints `no reference existed`. A nightly run or a rebaseline run then publishes its lists as the reference.
If the artifact is listed but the download fails, or it holds no `manifest.tsv` or `commit.txt`, the run fails.
If the reference lists a document as `ok` and holds no word list for it, the run fails with `INCOMPLETE`.
A manual run waits for a running or a waiting nightly run. It never cancels it, so the nightly run always reaches the step that publishes the lists. Up to 100 runs wait in the queue; when it is full, GitHub cancels the newest run.
Every run prints `READ ok=<n> error=<n> timeout=<n>`, the count of its documents by read status. If a shard holds no document, or fewer than 90% of its documents read `ok`, the run fails with `UNREAD`, with or without a reference. A broken extractor then never becomes the reference.
If the documents that read `ok` hold no words, the run fails with `EMPTY` or `THIN`, so an extractor that returns no text never becomes the reference.
If a shard holds fewer than 90% of the documents that the reference assigns to it, the run fails with `SHRUNK`. A new document does not count as held. A document of the reference that left the corpus keeps its place in the split, so its leaving moves no other document to another shard. The workflow also stops when the test documents folder holds no file, or fewer than 90% of the number of documents in the reference.
The step that joins the shards stops when a shard holds fewer rows than its header declares, when two shards list one document, or when the shards hold fewer than 90% of the documents of the corpus. It writes nothing then, so a cut-short run never becomes the reference.

## The lists

| file | content |
|---|---|
| `manifest.tsv` | `path status words ocr noise cost_s` for each document, the commit and the `test_documents` commit; the lists of one shard also hold its row count (`# documents`) and the document count of the corpus (`# universe`) |
| `words/<path>.tsv` | `count<TAB>word`, sorted; one file for each document that reads `ok` |
| `commit.txt` | the commit of the run that wrote the lists |

A word is a run of Unicode word characters in the NFC form of `result.content`, with no case folding.
Every run reads each document twice. A document marked `noise 1` differed between the two reads: only its stable core is compared, and only a lost word fails.
A document reads `ok` only when both reads succeed. If one read fails, the document has status `error` or `timeout` and no word list.
A document that fails to read gets one more try.

The extraction config and the tooling rules are in `scripts/ci/corpus-baseline/`. `config.json` has its own `ocr.tesseract_config.language`, so `--ocr-no-cache` takes effect. `tooling.json` lists the files of the corpus repository that are no test documents: every path with a dot component, the `scripts` and `mise-tasks` folders, root files of kind `*.md`, `*.toml`, `*.json` and `*.lock`, and the licence file of each `vendored` folder.

## Findings

| line | fails the run | meaning |
|---|---|---|
| `LOST <path> <word> x<n>` | yes | the document has `n` fewer copies of the word than the reference |
| `STATUS <path> baseline=ok now=<b>` | yes | the document read `ok` before and ends in `error` or `timeout` now |
| `STALE <path>` | yes | the reference lists a document that the run does not read any more, for example a path added to `tooling.json` |
| `MISSING <path>` | yes | a listed file is not on disk |
| `INCOMPLETE <path>` | yes | the reference lists the document as `ok` and holds no word list for it, or its word list does not add up to the word total of the manifest |
| `UNREAD only <n> of <m> documents read ok` | yes | the shard holds no document, or fewer than 90% of its documents read `ok` |
| `SHRUNK the shard holds <n> of the <m> reference documents of its slot` | yes | the shard holds fewer than 90% of the reference documents that the reference assigns to it; a new document does not count |
| `EMPTY ...` | yes | against a reference: fewer than 90% of the documents that held words still hold words. With no reference: under half of the documents that read `ok` hold a word |
| `THIN ...` | yes | the documents of the reference hold under 90% of the words that the reference holds |
| `FIXED <path> baseline=<a> now=ok` | no | the document did not read in the reference (`error` or `timeout`) and reads now |
| `GAINED <path> <word> x<n>` | no | the document has `n` more copies of the word |
| `NEW <path>` | no | the document is new: the reference does not list it |

A gained word, a document that reads now and a new document need no ledger line. The next nightly run writes them into the reference.
A document that did not read in the reference and does not read now is not a loss, so the run does not fail for it.

## Intended losses

`intended_losses.tsv` holds one line for each accepted lost word: `<path><TAB><word><TAB><count in the reference><TAB><count now><TAB><reason>`.
A line accepts the loss of that word in that document from the first count to the second count, and no other loss.
A later loss of another word, or of the same word from other counts, fails.
A document that stops being read has the word `*`, the word total of the reference and `0`.
A document that read `ok` and now ends in `error` or `timeout` is never accepted.
After the reference holds the loss, the line has no effect while the word stays out of the document. If the word comes back and a later run loses it again from the same count, the line accepts that loss too. Remove the line when the reference holds the change.

## Local run

Fetch the whole corpus (`python3 test_documents/scripts/fetch_corpus.py`), then run `mise run corpus:baseline:write`. It writes the lists to `target/corpus-baseline`, a folder that git ignores.
Change the code, then run `mise run corpus:baseline:check` to compare with those lists. If `target/corpus-baseline` does not exist, the check stops at once with a message and a nonzero exit code. Run the write task again, for example after `cargo clean`.
Add a shard such as `0/2` to read half of the documents.
The task needs the pinned Tesseract data of `scripts/ci/corpus-baseline-tessdata.sh` in `TESSDATA_PREFIX`.
