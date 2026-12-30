# Corpus word check

The workflow `ci-corpus-baseline.yaml` reads every test document in `test_documents` whole with the release CLI. It reads the tracked files and the objects of `corpus.lock.json`, without the repository tooling listed in `scripts/ci/corpus-baseline/tooling.json`. A lost word fails the run when an independent reading of the document holds it (`scripts/ci/README.md`, "Which lost words count"), unless the ledger names that loss.

No word list is stored in the repository. The reference is the newest live artifact `corpus-words` from main of this repository.

## When CI runs

The workflow runs nightly and on a manual dispatch from main, in two shards. It has no pull request trigger and no push trigger.
Each run downloads that artifact and compares its new lists with it. The newest artifact wins, so a rebaseline run becomes the reference. A re-run of an older run uploads nothing when the reference is of a newer commit. A manual check run uploads nothing, so it is never the reference.
Only the nightly run and a manual run with the `rebaseline` input upload lists. The artifact holds the commit in `commit.txt`, and it expires after 90 days. A red nightly run uploads the old lists again, unchanged, when they lack the lists of a newer rule, with the lists of the run in the folder `since/` (`scripts/ci/README.md`, "A reference from before a rule").
A `rebaseline` run compares nothing: it judges its lists against the floors alone and publishes them as the new reference.
If no live artifact exists, because none was published or every one expired, the run compares nothing and judges its lists against the floors alone. It prints `no reference existed`. A nightly run or a rebaseline run then publishes its lists as the reference.
If live artifacts of that name exist but none is from main of this repository, the run fails; a `rebaseline` run publishes a new reference.
If the artifact is listed but the download fails, or it holds no `manifest.tsv` or `commit.txt`, the run fails.
If the reference lists a document as `ok` and holds no word list for it, the run fails with `INCOMPLETE`.
A manual run waits for a running or a waiting nightly run. It never cancels it, so the nightly run always reaches the step that publishes the lists. Up to 100 runs wait in the queue; when it is full, GitHub cancels the newest run.
Every run prints `READ ok=<n> error=<n> timeout=<n>`, the count of its documents by read status. If a shard holds no document, or fewer than 90% of its documents read `ok`, the run fails with `UNREAD`, with or without a reference. A broken extractor then never becomes the reference.
If the documents that read `ok` hold no words, the run fails with `EMPTY` or `THIN`, so an extractor that returns no text never becomes the reference.
If a shard holds fewer than 90% of the documents that the reference assigns to it, the run fails with `SHRUNK`. A new document does not count as held. A document of the reference that left the corpus keeps its place in the split, so its leaving moves no other document to another shard. The workflow also stops when the test documents folder holds no file, or fewer than 90% of the number of documents in the reference.
The step that joins the shards stops when a shard holds fewer rows than its header declares, when two shards list one document, or when the shards hold fewer than 90% of the documents of the corpus. It writes nothing then, so a cut-short run never becomes the reference.

## The lists

| file                   | content                                                                                                                                                                                                                                                                                      |
| ---------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `manifest.tsv`         | `path status words ocr noise cost_s mime` per document, and header lines (commits, `# documents`, `# words-format <n>`, `# grading <n>`, `# output-format <name>`)                                                                                                                           |
| `words/<path>.tsv`     | `count<TAB>word`, sorted; one file for each document that reads `ok`                                                                                                                                                                                                                         |
| `other/<path>.tsv`     | the other reading of each hyphen between two words of the document, in the form of `words/`                                                                                                                                                                                                  |
| `numbers/<path>.tsv`   | the numbers of the document as they are printed, in the form of `words/`; `unsigned ` stands before one with no sign and no separator, and `open ` before the second entry of one that follows a dash that is no sign                                                                        |
| `since/`               | the lists of a later run, for the rules that the lists above do not serve; most references have none                                                                                                                                                                                         |
| `commit.txt`           | the commit of the run that wrote the lists                                                                                                                                                                                                                                                   |
| `readings/<path>.json` | what Tesseract read on a scan that lost words or grew, and the readings that the run took over from an earlier run, also those that it did not need. Only the folder of a run has it, not the reference: the next run takes it with `--readings` (`scripts/ci/README.md`, "Stored readings") |

`mime` is the `mime_type` that the CLI reports for the document, or `-` when the document does not read.
A manifest of six cells, written before `mime` existed, still loads.
A word is a run of Unicode word characters in the NFC form of `result.content`, with no case folding. A hyphen or soft hyphen at a line end joins the word to the next line, unless that line starts with a capital; the word lists of format 2 hold the joined word. A reference without the `# words-format 2` line was written before the join: the run prints `NOTCOMPARED` and grades no word until the next green run publishes lists of format 2.
`config.json` names the output format, and the manifest records it in `# output-format`. A reference of another output format, or of none, gives the `FORMAT` finding.
Every run reads each document twice. A document marked `noise 1` differed between the two reads: only its stable core is compared, and only a lost word fails.
A document reads `ok` only when both reads succeed. If one read fails, the document has status `error` or `timeout` and no word list.
A document that fails to read gets one more try.

The extraction config and the tooling rules are in `scripts/ci/corpus-baseline/`. `config.json` sets an empty `ocr.tesseract_config`, which keeps the reads on the explicit Tesseract settings. `tooling.json` lists the files of the corpus repository that are no test documents: every path with a dot component, the `scripts` and `mise-tasks` folders, root files of kind `*.md`, `*.toml`, `*.json` and `*.lock`, and the licence file of each `vendored` folder.

## Which source readings parse markup

The source reading of `html`, `htm`, `xml` and `rst` is made through a parser, so a tag, directive name, option
name or comment is no word of the reading. The reading of `rst` keeps the text of directives, roles and links and
the text option values that the extractor prints (`scripts/ci/README.md`, "Which lost words count").

## Findings

| line                                                                                                        | fails the run | meaning                                                                                                                                                                                                                                                                                                    |
| ----------------------------------------------------------------------------------------------------------- | ------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `LOST <path> <word> x<n>`                                                                                   | yes           | the document has fewer copies of the word than the reference, and `n` of the missing copies count: the independent reading holds them, or the document has no reading and no OCR read it. A number is compared in the same way, with its sign and its separators                                           |
| `REPEATED <path> ...`                                                                                       | yes           | more than 30% of the text of the document is a second copy that neither the reference nor the independent reading holds                                                                                                                                                                                    |
| `GREW <path> ...`                                                                                           | yes           | the document has no independent reading, and its text is more than 30% longer than in the reference: a person compares the output with the document                                                                                                                                                        |
| `FORMAT ...`                                                                                                | yes           | the reference names another output format than `config.json`, or none: no word is graded                                                                                                                                                                                                                   |
| `NOTCOMPARED ...`                                                                                           | no            | the word lists of the reference are of an older format: no word is graded, and every other finding stays                                                                                                                                                                                                   |
| `NOTGRADED ...`                                                                                             | no            | the reference has no lists for the numbers, the repeated text and the scans that only Tesseract reads: the words alone are graded                                                                                                                                                                          |
| `UNCONFIRMED <path> reading=<source>: ...`                                                                  | no            | the document lost words and none of them counts: the reading holds none of them, or an OCR document has no reading (`none`)                                                                                                                                                                                |
| `UNREAD-SCAN <path> <n> lost tokens not confirmed: ...` or `UNREAD-SCAN <path> new text not confirmed: ...` | yes           | the scan changed, and `n` lost words, or a growth of more than 30%, are not confirmed because the time for scans (`--scan-limit`) ended or Tesseract failed on a page; the line says which. The next run goes on after the time limit. A person accepts a failed page with ledger lines or a new reference |
| `STATUS <path> baseline=ok now=<b>`                                                                         | yes           | the document read `ok` before and ends in `error` or `timeout` now                                                                                                                                                                                                                                         |
| `STALE <path>`                                                                                              | yes           | the reference lists a document that the run does not read any more, for example a path added to `tooling.json`                                                                                                                                                                                             |
| `MISSING <path>`                                                                                            | yes           | a listed file is not on disk                                                                                                                                                                                                                                                                               |
| `UNKNOWN <path> ...`                                                                                        | yes           | the `--only` file names a document that neither the corpus nor the reference holds                                                                                                                                                                                                                         |
| `INCOMPLETE <path>`                                                                                         | yes           | the reference lists the document as `ok` and holds no word list for it, or its word list does not add up to the word total of the manifest                                                                                                                                                                 |
| `UNREAD only <n> of <m> documents read ok`                                                                  | yes           | the shard holds no document, or fewer than 90% of its documents read `ok`                                                                                                                                                                                                                                  |
| `SHRUNK the shard holds <n> of the <m> reference documents of its slot`                                     | yes           | the shard holds fewer than 90% of the reference documents that the reference assigns to it; a new document does not count                                                                                                                                                                                  |
| `EMPTY ...`                                                                                                 | yes           | against a reference: fewer than 90% of the documents that held words still hold words. With no reference: under half of the documents that read `ok` hold a word                                                                                                                                           |
| `THIN ...`                                                                                                  | yes           | the documents of the reference hold under 90% of the words that the reference holds                                                                                                                                                                                                                        |
| `FIXED <path> baseline=<a> now=ok`                                                                          | no            | the document did not read in the reference (`error` or `timeout`) and reads now                                                                                                                                                                                                                            |
| `GAINED <path> <word> x<n>`                                                                                 | no            | the document has `n` more copies of the word                                                                                                                                                                                                                                                               |
| `NEW <path>`                                                                                                | no            | the document is new: the reference does not list it                                                                                                                                                                                                                                                        |

A gained word, a document that reads now and a new document need no ledger line. The next nightly run writes them into the reference.
A document that did not read in the reference and does not read now is not a loss, so the run does not fail for it.

## Intended losses

`intended_losses.tsv` holds one line for each accepted lost word: `<path><TAB><word><TAB><count in the reference><TAB><count now><TAB><reason>`.
A line accepts the loss of that word in that document from the first count to the second count, and no other loss.
A later loss of another word, or of the same word from other counts, fails.
A document that stops being read has the word `*`, the word total of the reference and `0`. A document that prints its text twice, or that has a `GREW` line, has the word `*`, the word total that the finding names and the word total now; the first total can come from `since/` when that holds the newer lists. The same line accepts an `UNREAD-SCAN` line for new text when Tesseract has tried every page, including pages it could not read; a scan stopped by the time budget before trying every page must finish its page attempts first.
A document that read `ok` and now ends in `error` or `timeout` is never accepted.
After the reference holds the loss, the line has no effect while the word stays out of the document. If the word comes back and a later run loses it again from the same count, the line accepts that loss too. Remove the line when the reference holds the change.

## Choosing the documents of a change

The job `corpus-words` of `ci-focused-pr.yaml` checks the documents that a push to main can change.
It runs after the merge, because CI runs on main only: no check runs before the merge of a pull request.
It reads the paths that changed since the commit of the reference and compares the selected documents with the
reference. A newer push cancels the run of an older push, so the range starts at the reference and not at the push:
the commits of a cancelled run stay in the range of the newest run. A reference whose commit is not in the history
gives the full check. A loss shows on the commit that caused it or on a later one, not at the next nightly run.
The reference must be of an ancestor of the pushed commit. When it is not, for example when the job of an older push
runs again after a later nightly run, the job prints the commit of the reference, runs no check and ends green. The
lists of that reference are of another commit, and the nightly run reads every document. When git cannot answer the
ancestor question, the job fails with the error of git.

A push starts the job only when it changes a path of the `on.push.paths` filter of the workflow. A path outside the
filter starts no check, and the next push that passes the filter checks it. `test_corpus_words_job.py` fails when a
file of the repository, at any depth, that `reach.json` lists under `everything` is outside the filter.

A change to one extractor does not need every document.
`scripts/ci/corpus-reach.py select` reads the changed paths and the reference, and prints the documents that the
change can reach. The reference is the newest live artifact, as for a full run. The job passes the changed paths
split by NUL, as `git diff -z` writes them, so each path arrives whole: a line end, a space or a quote is a part of
the name. A path that is not UTF-8 gives the full check. It chooses the documents from the changed paths:

- A path in no rule of `scripts/ci/corpus-baseline/reach.json`, a pinned path (the check itself, `.github/actions/`,
  `scripts/ci/install-system-deps/`, `mise.toml`) or a shared helper of the extractors gives the full check, the same
  documents as the nightly run.
- A path in `docs/`, `e2e/`, `packages/`, the tests of a crate, or a crate that the CLI does not depend on gives no
  check, so nothing needs a build.
- A file of one extractor gives the documents whose MIME type that extractor lists in `supported_mime_types`, plus
  the documents of each extractor that names it in code, directly or through other extractors. A name is
  `extractors::<name>`, `super::<name>` or a type that `extractors/mod.rs` re-exports. A name in a comment is no
  call. The `archive`, `email` and `ppt` extractors read their members with the whole registry, so any extractor
  change selects their documents too. The job also reads the extractor sources at the start of the pushed range
  (`--base-rev`), because the reference was read with those sources. A format that the push removes from a list keeps
  its documents in the check. If git cannot read those sources, or the history lacks the commit of the reference,
  the job runs the full check against that reference.
- A change of the ledger selects the documents that it names. The selection reads the ledger with the parser of the
  check, so a malformed line fails the job before any verdict.

The selection uses the `mime` cell of the reference and not the file extension, because the content can override the
extension. A reference with no `mime` cell gives the full check. No reference gives no check for an extractor
change, because the run would compare nothing.

`scripts/ci/test_corpus_reach.py` fails when an extractor has no entry in `reach.json` (`NOENTRY`), an entry has no
extractor (`STALE`), an extractor lists no MIME type (`NOMIME`), or a MIME type name cannot be resolved
(`UNRESOLVED`). Add the new extractor to `reach.json` with the value `own`. The formats of an extractor come from
its source, never from the map.

`scripts/ci/test_corpus_words_job.py` runs the job against stubs, with each condition, `env:` and `with:` of the
workflow read as data: the range of commits, the reference download, the run flag, the `--only` list, and the steps
that run for each event. A list of the steps is a literal in the test. Each `uses:` step and each stubbed command can
fail, a tool on one line of a step alone, and the job must end red at that step: a `continue-on-error` on any step or
on the job fails a test. A `|| true` on a stubbed command fails a test when no other line of the same step ends the
job red for that failure. A tool called by its path fails a test, because no stub stands before it. The job sets
`shell: bash`, so every step stops on a failure inside a pipe, and the test runs each step in the shell that the
workflow gives it.

`scripts/ci/test_corpus_report.py` runs `run` and then `report` against a fake `gh` that records its calls.
`scripts/ci/test_main_only_ci.py` keeps the report jobs to their permissions, their triggers and their queue.

`corpus-baseline.py run --only FILE` reads and compares the documents named in FILE and no others. The 90% floors
count those documents. A lost word in another document is not read. A name in FILE that neither the corpus nor the
reference holds fails the run with `UNKNOWN`.

## Issues for regressions

Every `run` also writes `findings.json` to its output folder. It holds one row for each document that got worse (its MIME type, the kind of the regression, the counted lost words with their total, and up to 50 of them), the documents that read `ok`, whether the run graded any word (`words_graded`), and the findings that fail the whole run. A loss that the ledger accepts has no row. A lost word counts only where an independent reading of the document holds it (`scripts/ci/README.md`, "Which lost words count"). The file is not part of the reference.

The command `corpus-baseline.py report` reads the `findings.json` of the shards and keeps the issues of the repository in step with it. It runs in one job of each workflow that checks words on main: `report` in `ci-corpus-baseline.yaml` (nightly run) and `corpus-report` in `ci-focused-pr.yaml` (push to main that selected documents). Each job has `issues: write` and uses the token of the workflow. Both jobs share one queue with `queue: max`, so a waiting report is never replaced by a newer one, and no job cancels a report of the other workflow. The workflow of the push cancels its own run when a newer push to main arrives, and that also stops a push report that runs. The next report sees any issue already filed before the stop and deduplicates it.
A job runs after a red word check, because a lost word is what it reports. It never runs for a pull request or for a manual run that rebaselines. A manual run on main without `rebaseline` is a complete run: it reports like the nightly run, so `gh workflow run ci-corpus-baseline.yaml --ref main` reconciles the issues after the scheduled run has passed. The command also checks `GITHUB_EVENT_NAME`, `GITHUB_REF` and `REBASELINE`, and prints `SKIP` when the run is not a nightly, manual or push run on main, or when a manual run rebaselines. Only a complete run (nightly or manual) changes or closes an issue; a push run only adds issues.

The command files a standalone issue for each MIME type and first red commit. A format with a regression at two different commits has two issues. A new issue names the last green commit, the first red commit and one command that reproduces the loss. Standalone reports file every actionable group before advancing the checkpoint, with a pause between API writes. If a write fails, the next report deduplicates the issues already filed and retries the remaining groups. The legacy tracker mode retains the `--limit` cap (default 10) and lists overflow in the tracker; standalone mode ignores that cap.
A later run changes an issue only when a document that it read changes. It writes the body again in place (summary line, table, collapsed word lists) and adds one short change note as a comment. The format is in `scripts/ci/README.md`. A document that the run did not read, as in a push run that reads a subset, keeps its last state and its line in the list. Both workflows use issue #5099 as the shared machine checkpoint. A complete report advances its applied revision, and a partial report preserves it. Issue #5099 can stay closed while the reports maintain the marker. When every document of an issue reads its words again, the command closes the issue with a link to the commits that fixed it.
If the reference changes, a rebaseline never closes an issue by itself. The command grades each open issue of the old reference against the words of the run: it closes the issue when every lost word is back, and otherwise comments once and keeps it open. It never closes an issue that a person assigned or reopened. The rules are in `scripts/ci/README.md`, "Rebaselining".
If the run fails as a whole (`UNREAD`, `EMPTY`, `THIN`, `SHRUNK`, `MISSING`, `INCOMPLETE`, a shard without findings, or shards that compare with different references), the command files one run issue and changes no group issue. It closes the run issue when the run is whole again.
If the run has no reference, the command files nothing.

## Local run

Fetch the whole corpus (`python3 test_documents/scripts/fetch_corpus.py`), then run `mise run corpus:baseline:write`. It writes the lists to `target/corpus-baseline`, a folder that git ignores.
Change the code, then run `mise run corpus:baseline:check` to compare with those lists. If `target/corpus-baseline` does not exist, the check stops at once with a message and a nonzero exit code. Run the write task again, for example after `cargo clean`.
Add a shard such as `0/2` to read half of the documents.
The task needs the pinned Tesseract data of `scripts/ci/corpus-baseline-tessdata.sh` in `TESSDATA_PREFIX`.
