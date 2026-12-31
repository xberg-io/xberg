# CI Workflow Scripts

This directory contains extracted scripts from GitHub Actions CI workflows, organized by workflow type.

## Overview

- **Total Scripts**: 41 (27 Bash + 14 PowerShell)
- **Documentation**: See `SCRIPT_MAPPING.md` for detailed workflow-to-script mapping
- **All Scripts**: Production-ready with proper error handling and documentation

## Directory Structure

```text
scripts/ci/
├── README.md               ← This file
├── SCRIPT_MAPPING.md       ← Detailed workflow-to-script mapping guide
├── docker/                 ← Docker image build and test scripts
├── go/                     ← Go bindings scripts
├── java/                   ← Java bindings scripts
├── node/                   ← Node/TypeScript NAPI scripts
├── python/                 ← Python wheel build scripts
├── ruby/                   ← Ruby gem build scripts
├── rust/                   ← Rust core and CLI scripts
├── csharp/                 ← C# bindings scripts
└── validate/               ← Validation and linting scripts
```

## Quick Start

### Running a Script

**Bash scripts:**

```bash
./scripts/ci/docker/build-image.sh core
./scripts/ci/python/run-tests.sh true
```

**PowerShell scripts:**

```powershell
& ./scripts/ci/go/build-ffi.ps1
& ./scripts/ci/rust/package-cli-windows.ps1 -Target "x86_64-pc-windows-msvc"
```

### Sourcing Scripts

For library path setup scripts:

```bash
source ./scripts/lib/library-paths.sh
setup_all_library_paths
./scripts/ci/python/run-tests.sh true
```

## Scripts by Workflow

### Docker (`docker/`)

- `free-disk-space.sh` - Clean up CI disk space
- `build-image.sh` - Build Docker image variant
- `check-image-size.sh` - Validate image size constraints
- `save-image.sh` - Save Docker image as tar.gz artifact
- `collect-logs.sh` - Collect container logs on failure
- `cleanup.sh` - Clean up Docker resources
- `summary.sh` - Print test summary

### Go (`go/`)

- `build-ffi.sh` - Build FFI library (Unix)
- `build-ffi.ps1` - Build FFI library (Windows)
- `build-bindings.sh` - Build Go bindings with CGO (Unix)
- `build-bindings.ps1` - Build Go bindings with CGO (Windows)
- `reorganize-libraries.ps1` - Reorganize FFI libraries for Windows
- `run-tests.sh` - Run Go tests with library paths

### Java (`java/`)

- `build-java.sh` - Build Java bindings with Maven
- `run-tests.sh` - Run Java tests with Maven

### Node/TypeScript (`node/`)

- `build-napi.sh` - Build NAPI bindings with artifact collection
- `unpack-bindings.sh` - Unpack and install bindings from tarball

### Python (`python/`)

- `clean-artifacts.sh` - Clean previous wheel artifacts
- `install-wheel.sh` - Install platform-specific wheel
- `run-tests.sh` - Run tests with optional coverage

### Ruby (`ruby/`)

- `install-ruby-deps.sh` - Install bundle dependencies (Unix)
- `install-ruby-deps.ps1` - Install bundle dependencies (Windows)
- `vendor-xberg-core.py` - Vendor core crate for packaging
- `configure-bindgen-windows.ps1` - Configure bindgen headers (Windows)
- `configure-tesseract-windows.ps1` - Configure Tesseract (Windows)
- `build-gem.sh` - Build Ruby gem
- `install-gem.sh` - Install built gem
- `compile-extension.sh` - Compile native extension
- `run-tests.sh` - Run RSpec tests

### Rust (`rust/`)

- `configure-bindgen-windows.ps1` - Configure bindgen headers (Windows)
- `run-unit-tests.sh` - Run Rust unit tests
- `package-cli-unix.sh` - Package CLI as tar.gz (Unix)
- `package-cli-windows.ps1` - Package CLI as zip (Windows)
- `test-cli-unix.sh` - Test CLI binary (Unix)
- `test-cli-windows.ps1` - Test CLI binary (Windows)

### C# (`csharp/`)

- `build-csharp.sh` - Build C# bindings with dotnet
- `run-tests.sh` - Run C# tests with dotnet

### Validate (`validate/`)

- `run-lint.sh` - Run all linting and validation checks via Task

### Corpus word check (`corpus-baseline.py`)

The nightly workflow `ci-corpus-baseline.yaml` reads every test document and compares its words with the reference.
The `report` command of `corpus-baseline.py` files the losses as issues. Keep the format below when you change the
reporter. The tests in `test_corpus_report_flow.py` check it.

#### Which runs report

- A `schedule` run on main reports.
- A `workflow_dispatch` run on main reports when it does not rebaseline. It is a complete run, so it reconciles, files,
  updates the bodies and closes like the nightly run. Use `gh workflow run ci-corpus-baseline.yaml --ref main` to start one.
- A `workflow_dispatch` run with `rebaseline` compares nothing and files nothing.
- A run files no issue for a loss when an issue with the same document, words and counts closed after the checked
  commit was made and main had a newer commit by then: the run is older than the fix. A run on the merge commit of the
  fix, or on a later one, files the loss again if it is still there.
- A `push` run on main only adds new issues. Only a complete run changes or closes an issue.
- A manual run and the nightly run of one day use the same summary issue for that night.

#### A run that wrote no findings

Each workflow passes `--build-outcome` to `report`. The nightly workflow also passes `--test-outcome`, and it reads the outcome of the build from the result of the `build-cli` job, so a failure of any step of that job counts. If the test job of the nightly run failed, the check never starts, and the run issue says "the tests of the word check failed" and links the run. If the job or step that builds the CLI failed, the run issue says "the CLI did not build" and links the run. Each shard of the nightly run uploads `read-outcome.txt` beside its findings: the shard name, a space and how its read step ended. If a step before the read step failed, the outcome is `skipped`, and the run issue names that shard and says its documents were not read. A push run has one shard, and the report reads the outcome of its read step from `--read-outcome`. Any other missing findings file is a lost shard, and the issue counts the shards. A lost word still fails the read step and still reaches the report.

#### Issue body

The reporter writes the body again, in place, each time the group changes. The body always shows the current state:

1. One summary line: the number of documents, the format, the first bad commit with its date, the real words lost
   (with the number of numbers among them), and the trend of the last change.
2. A table of the 10 worst documents: document, real words lost, and at most 5 example words.
   The table counts the other documents in a last row. A group of one document shows its full path; a larger group
   shortens a long path in the middle. If a document lost the same words as a document above it, the example cell
   ends with "(same as <path>)". The two rows stay separate.
3. The full word lists in a collapsed `<details>` block, one line for each document.
4. The steps to reproduce, with the document that lost the most real words, the last commit without the losses, the
   commits between the two, and the run.

The state of the group is in a hidden marker at the end of the body. The reporter reads it on the next run.

#### Change comment

A comment is one short note, never a list of words. It names the commit and the day, the documents that recovered,
the documents that got worse or lost fewer words (at most 10 names for each group), and the size of the group now:

> At a1431fc (17 Dec): 3 documents have no lost word left: 10075815, 138102346 and nougat_047. None got worse.
> Now 28 documents, 312 real words.

The note says "1 document has no lost word left" for one document and "N documents have no lost word left" for more.

A run that changes nothing writes no comment. A change in a word that is not counted writes nothing.
A group filed before the grading has no `oracle` mark in its state. The next run grades it again and rewrites it
once, with no comment unless a document recovered. The group closes when no counted word is left.

A person owns an issue when it has an assignee or a `reopened` event. The reporter never closes such an issue.

#### Which lost words count

The run counts a lost word only where an independent reading of the document holds it. One grading decides the
`LOST` lines, the rows of `findings.json`, the issues and the exit code. A word counts when the reading holds more
copies than the document now reads. The count is the smaller of the copies lost and the copies missing from the document.

The reading is the first of these that exists:

1. The ground-truth file that belongs to this document and to no other. It is `ground_truth/<folder of the document>/<name>.txt`
   (`images/a.png` has `ground_truth/images/a.txt`), then `ground_truth/<extension>/<name>.txt` when no other document
   has the same name and extension, then `ground_truth/<folder of the document>/<name>.md`. A file that two documents
   could take is never taken by its name alone. Two documents with the same bytes count as one document, so copies
   share their truth. A file under `ground_truth/` is a truth file, never a second document with the same name.
2. The text layer of a PDF, read with `pdftotext` (at least 10 words).
3. The source text of a text format (`rst`, `tex`, `latex`, `md`, `html`, `txt`, `json`, `xml`, `csv`, `tsv`, `org`).
   Markup is read through a parser of the Python standard library, and the reading holds what the extractor prints:
   - `html` and `htm`: the text, and the values of `alt` and `src` of an `img` and of `aria-label` of an `svg`. A tag
     name, an attribute name, any other value (a link address, a class), a comment and the body of a `script` or a
     `style` are no words of the reading. The body of a `math/tex` script is read, because it is an equation.
     A tag inside a word (`<span>W</span>ord`) does not part it.
   - `xml`: the text, the CDATA sections, the element names, and the names and values of the attributes. The extractor
     prints an element as `name (attribute: value)`. A comment and a namespace declaration are no words of the
     reading. A file that is not well-formed has no reading.
   - `rst`: the text, a directive argument and body that the extractor prints, a text option such as `caption`,
     `subtitle`, `alt` or the `header` of a `csv-table`, the content of an inline role or link, a verbatim body, a
     link target's source line and a footnote or citation reference label, as plain output prints them. A directive
     name, an option name or hidden option value, a comment, a substitution name and the label of a footnote
     definition are no words of the reading. A directive argument that names a language, a module or a path, such as
     the one of `code-block`, `module`, `toctree` or `plot`, is no word of the reading either. A link target's source
     line holds the first word of its name as `_name`, so a new copy of `_name` in the document is no loss of `name`.
4. For an epub, the text of its XHTML members and the `alt` of each `img`, read with the `zipfile` module and the same
   HTML parser. An epub that lists one of its XHTML members as encrypted has no reading.
5. For an `ipynb` notebook, its cell sources and one text form of each output: the form that the extractor writes
   (`text/plain` at the plain output format; else the first of `text/latex`, `text/html`, `text/markdown` and
   `text/plain` that holds text). An error output gives its name, its message and its traceback. The codes that
   colour a terminal text are removed, and the text after a carriage return overwrites the start of its line, as a
   terminal shows it. Image data and attachments are not read.
6. For an image or a PDF that OCR read, what Tesseract alone reads on it (`tesseract`), at 300 dpi for a PDF. The reading
   holds only the words that Tesseract gives a confidence of 90 or more, and no single letter. A page where fewer than
   half of the words reach 90 has no reading. The run makes this reading only for a scan that lost something or grew.

A Word, PowerPoint or OpenDocument file with pictures and no ground truth has two readings (`office`). The product reads its pictures by
OCR, so a lost word can be a misread one:

- A lost word counts when an XML part of the file holds it, or when Tesseract is sure of it on a picture (rule 6).
  Any other lost word is `UNCONFIRMED`. Every lost copy of a word of the XML parts counts, also a copy that stood on a
  picture.
- A lost word with a digit and a lost number always count.
- The loss of a word that stands only on a picture stays green when Tesseract reads it with a confidence below 90, or
  not at all.
  In a formula, the loss of a LaTeX command, of a sign and of a name such as `a_n` stays green.
- Tesseract reads the pictures only for a lost word that no XML part holds. `--scan-limit`, the stored
  readings and `UNREAD-SCAN` apply as for a scan, with a picture in place of a page.
- A file that embeds another document, a file with a part that cannot be read, and a file with an EMF, a WMF or any
  other picture that Tesseract cannot read have no reading, so each lost word counts. A PNG beside the EMF does not
  change that. The same holds for the other Office formats.

Where a reading exists, it decides. A word that the reading lacks does not count, so a short ground truth hides it.
A word is a run of Unicode letters, digits and underscores in NFC. There is no case folding, no word list and no length floor.
A hyphen or soft hyphen at the end of a line joins the word to the first letter of the next non-blank line, unless that
letter is a capital. The join applies to every reading and to the text of both builds, so a word that a build repairs is
neither lost nor gained. A word that a hyphen joins in one build and splits in the other is not lost either: the run
also holds the other reading of each hyphen between two words (the two halves, or the two words as one word). The
reference keeps the other readings of its build in `other/`, beside `words/`. A copy that the new build holds only in
the other reading is not missing, unless the reference held it in its other reading too. The rule holds in both
directions: `well-known` in the reference and `wellknown` in the new build is no loss either. Only the copies of
`wellknown` that the reference did not have stand for the pair.

The words of a build are the words of its content. The config sets `content_filter` to keep headers, footers and
footnotes in the content, so a word that a build moves from the body to a header is not lost. The config does not set
`include_document_structure`: with the plain output, the structure changes the content itself.

A file is read at its own encoding: a byte-order mark first, then the encoding that markup declares in its first
1024 bytes, then UTF-8 when the bytes hold no NUL. Any other file is read at the
encoding that the `charset-normalizer` package detects, so Shift-JIS, EUC-JP, KOI8-R, Windows-1251, Windows-1252 and
UTF-16 without a byte-order mark read as text. When the package accepts Windows-1252 with no more mess than its own
pick, the file is read as Windows-1252: for Western text the package often picks another Latin code page that reads
the same bytes as equally clean text but turns `Ø` into `Ř` and `ñ` into `ń`. A file that the package finds no
encoding for has no reading.

Only a declaration names the encoding of markup: the XML declaration of an `html`, `htm`, `xml` or epub page, and
the `<meta charset>` or `<meta http-equiv="content-type">` of an `html`, `htm` or epub page. The same words in the
text, a script or a comment declare nothing. A declared encoding that cannot read its own declaration is ignored, such
as UTF-16 in a page of single bytes.

A document with no reading counts all its lost words, unless OCR read it in the reference or in the new build. An OCR
document with no reading counts none. When a document lost words and none of them counts, the run prints
`UNCONFIRMED <path> reading=<source>: <n> lost tokens, none counted` and goes on. The source is `ground-truth`,
`text-layer`, `source`, `tesseract`, `office` or `none`. An `UNCONFIRMED` document never fails the run and files no issue.

A reading that cannot be made is no reading. If `pdftotext` times out, exits with an error or finds no PDF, the
document has no reading, and the two rules above apply. For a failure of `tesseract` see "The time for scans". A text format that writes a character as an escape (`html`,
`htm`, `xml`: character references; `json`: string escapes) is read after its escapes are decoded.

The manifest of a reference names the format of its word lists in a `# words-format <n>` line. A reference without the
line was written before the line-end join, so its words cannot be compared with this run. The run then prints one
`NOTCOMPARED` line, grades no word and still checks the status of every document. It writes its own lists in the
current format, and the next green run publishes them as the reference.

A run that grades no word (`NOTCOMPARED`, `FORMAT`) sets `words_graded` to false in `findings.json`. A `FORMAT` run
fails as a whole, so its report changes no group. The report of a `NOTCOMPARED` run leaves each document that lost
words as it is, and closes no issue for it. A document that did not read before and reads now still recovers, except in
a group filed before the grading. The old report wrote a failed read over the lost words, so such a group can still owe
a word, and the run leaves it as it is.

A document that lost words and then fails to read keeps its lost words, with the copies that bring them back. The issue
shows the failure until the document reads again. Only a run that grades the words can close the issue.

The config file `corpus-baseline/config.json` sets `output_format`. The reference run and the nightly run read it, so
both read the content at the same format and a change of the default of the extractor moves neither. `run` stops when
the config names no format. The manifest of a reference records the format in a `# output-format <name>` line. If the
reference names another format, or none, the run prints one `FORMAT` finding, grades no word and fails. The report
names the finding in the run issue, and that issue stays open. `merge` refuses parts of two formats.

`pdftotext` is part of poppler. Run `apt-get install poppler-utils` or `brew install poppler` before `corpus-baseline.py run`.
Then run `pip install -r scripts/ci/corpus-baseline/python-requirements.txt` for the encoding detector. Run
`apt-get install tesseract-ocr` or `brew install tesseract` for the reading of scans. The run stops with the install
command if one is missing. The workflows install all three. A counted lost word fails the run. A run with
`--scan-limit 0` needs no Tesseract.

The example words in the table are the most lost words of a document: words of 4 or more letters first, then shorter
words, then numbers. `findings.json` holds the counted words of each document only.

#### The time for scans

Tesseract reads one page after the other. `--scan-limit <seconds>` is the time for all scans of a run, and the nightly
workflow gives each shard 600 seconds. The page under way at the limit is read to its end.

At the limit the run keeps every other finding. It fails with one `UNREAD-SCAN <path>` line for each changed scan that
is not read to its end, so its lists never become the reference. The report files nothing for an unread scan and does
not close its issue. When the pages that were read prove a part of the losses, the report files that part, and the
issue keeps each lost word that it recorded before.

A scan with a page that Tesseract cannot read fails in the same way while it has a lost word, or a growth of more than
30%, that nothing confirms. The line gives the reason: the time ended before a page, or the pages that failed or timed
out. The next run goes on after the time limit by itself, and tries a failed page once more. A page that failed in two
runs is tried again only with another version of Tesseract, so a person accepts the change with ledger lines or with a
new reference. A scan that did not change is never read and never fails.

#### Stored readings

The run keeps each reading that it made in `<out>/readings/<path>.json`, saved after each page. `--readings <folder>`
gives a later run these files. It takes a complete reading as it is and goes on with one that stops in the middle, so
nights with the same changed scans finish them. At its start it copies the readings of all its documents to its own
folder, also those that it does not need, so the next run has them too.

- The nightly workflow keeps them in the artifacts `corpus-readings-0` and `corpus-readings-1` for 90 days, also after a
  red run. The next run on main takes the newest one of each shard. If one cannot be downloaded, the run warns,
  reads those scans again and uploads no readings, so the next run starts from the earlier ones.
- A reading serves only a file with the same SHA-256 and the same rules number (`SCAN_RULES`). A damaged file is no
  reading. The run then reads the scan again.
- A reading names its Tesseract version and its language (`--ocr-language`, default `eng`). A page that has a text
  serves whatever version read it. A reading that is not complete starts again when the language differs.
- A run tries a page that fails or times out once. After two such runs the page has no text, until the version of
  Tesseract changes: it then gets two new tries. `failed` in the file counts them, and `failed_version` names the
  version. `pages` is 0 for a PDF that poppler cannot open, and the tries to count its pages stand under `0`.
- With `--scan-limit 0` the run reads no scan itself and uses the stored readings alone.

#### Measure and grade Markdown separately

Use the same pinned corpus, CLI build profile, model versions, shard settings and read budgets for Plain and
Markdown. Record extraction elapsed time and the `READ` counts for each format, including retries, errors and
timeouts. A shard that does not reach the read step is skipped, rather than a passing comparison.

To bootstrap Markdown, use a known-good signed CLI build and run with `--output-format markdown` in a separate
output directory without `--reference`. Require every intended shard to finish and inspect the read receipts before
using `merge --commit <full-build-commit>` to assemble its lists. The first run writes lists without grading them.
Keep the merged reference outside the rolling Plain artifact and record the corpus revision and artifact digest
alongside the build revision.

For a comparison, use `run --output-format markdown --reference <markdown-lists>
--reference-commit <full-build-commit>` with a fresh `--out` directory. The pin is required whenever the effective
format is Markdown, including when the config selects it. The checker uses the same word rules and refuses to grade
a mismatched output format. Pass `--ledger` only for intentional losses reviewed against that Markdown reference.
The scheduled job still runs the Plain check. Keep these Markdown receipts separate from the Plain issue reporter.

`corpus-baseline.py readings --root <corpus> --out <folder>` reads every scan, and the pictures of every
Word, PowerPoint or OpenDocument file, that have no other reading.
It takes a PDF or an image for a scan by its extension (`SCAN_EXT`), because it runs no extraction. A second call
goes on where the first stopped. It reads a scan again when the file, the rules, the version or the language changed.

#### Numbers

A word has no sign and no separator, so the words of `-5.40`, `5.40` and `5,40` are the same. The run therefore also
compares each number as it is printed, with its sign and its separators. A lost number counts, fails and closes as a lost
word does, and a ledger line accepts it in the same way. `numbers/` holds the numbers of each document, beside `words/`.

- A minus sign (U+2212) and an en dash are read as `-`, a plus sign stays `+`, and a currency sign is left out.
- A dash or a plus is a sign only when no letter, digit, dash, plus or closing bracket stands before it. A range, a
  code and a date have none.
- One space may follow the sign, except at the start of a line, where the dash is a bullet. Tesseract often reads
  the sign as a word of its own, and the same rules then decide whether it is one.
- The digits of a number with no sign and no separator are a word already. When they get a sign, `42` to `-42`, the
  lost number is `unsigned 42`.
- A dash that is no sign, as in `8.5-1.5`, can become one when a build puts the missing space back, `8.5 -1.5`. That is
  no loss.
- A number is not named when all its digits are lost words of the same run. Each lost copy of the digits stands for one
  number, so the loss of `-5.40` does not hide that `-6.40` lost its sign.
- A ledger line accepts only the word or the number that it names. To accept that `-5.40` left the document, write a line
  for `5`, one for `40` and one for `-5.40`.

#### Repeated text

A document that prints much of its text twice prints `REPEATED <path>` and fails. The run counts the copies of each word
of the reading that neither the reference nor the reading holds, less the words that are new to both. The document fails
when that is more than 30% of its text. Between two builds of the public corpus, every true repeat was above 34% and
every other document was under 25%. To accept a repeat, write a ledger line with the word `*`, the word total of the
reference and the word total now.

A document with no reading prints `GREW <path>` and fails when its text is more than 30% longer than in the reference.
Examples are a DOCX with no ground truth and a scan that Tesseract cannot read. The text can stand there twice, or the
extractor can now read more of the document. Compare the output with the document. If the new text is right, accept it
with the same ledger line as a repeat. If the text stands there twice, it is a fault of the extractor. A `GREW` line
files no issue. Between two builds of the public corpus that are 536 commits apart, 2 of 3,716 documents had such a
line. A text that now has fewer than 10 words is not graded, because one to three more words can be over 30% there.

The issue of a document that prints its text twice says so, also when the document loses words. After a rebaseline
no run can show that the repeat is gone, so the issue stays open until a person closes it. A run that cannot
read the document does not change this. A scan that grew by more than the limit while one of its pages cannot be
read can hold a repeat on that page. Its issue stays open until every page is read, also when its lost words are back.
That page can also hold the second copy itself. When the other pages show a repeat, the run therefore prints
`UNREAD-SCAN <path> new text not confirmed` in place of `REPEATED`, and fails until a run reads the page or a
ledger line accepts the repeat. It prints the same line when the text is more than 30% longer without the new words
that the other pages hold. The same ledger line accepts that text.

The first total of a ledger line with the word `*` is the one that the finding names. It comes from `since/` when that
folder holds the newer lists. A `STALE` finding names no total: its line has the total of the reference and `0`. For a
scan, the line counts only after each page was tried. A scan that the time limit stopped fails, also with such a line,
and goes on in the next run.

#### Tables and headings (a report, not a rule)

`run` compares the tables and the headings of each document with the reference and prints the changes on stderr. The
report fails no run, writes nothing to `findings.json` and files no issue. The nightly log of each shard holds it.

| Line                                                      | Meaning                                                                                                 |
| --------------------------------------------------------- | ------------------------------------------------------------------------------------------------------- |
| `TABLES-CHANGED <path> count=2->1`                        | The document has another number of tables.                                                              |
| `lost=[4x3] gained=[4x2]`                                 | Tables by shape, rows x cells of a row. `1x2+3x3` has one row of two cells too.                         |
| `row-words split=3 joined=3 shared=18`                    | Of 18 words that both runs hold, 3 left the words of their row and 3 stand beside words of another row. |
| `HEADINGS-CHANGED <path> level=["Shifts" 3->2]`           | The heading has the same words and another level.                                                       |
| `lost=["Cargo" level 2] gained=["Cargo by port" level 2]` | Headings that only one of the runs holds. A new text gives both.                                        |
| `TABLES compared=9 changed=1 unavailable=2`               | The sum of the run, and one like it for `HEADINGS`.                                                     |

- The tables come from `tables` of the JSON output, at every output format. The headings come from the `#` lines of
  Markdown. Plain text shows no heading, so the nightly Plain run counts every document as unavailable for `HEADINGS`.
  Compare two Markdown runs to see them.
- The lists are in `structure/<path>.json` beside the word lists. A reference from before this report has none, and a
  document whose reads of one run differ has none. Such a document is unavailable.
- Only a word that stands in one table row of the document shows a row that broke.
- The read of a document stops at a limit: 4,096 tables or headings, and 32,768 different words in tables. What reached
  its limit is unavailable as a whole and is not compared. The shapes and the row words of tables compare each on their
  own: the `TABLES` line counts the documents that lack only one of them as `shapes-unavailable` or
  `row-words-unavailable`.
- A sidecar that cannot be written or joined prints `STRUCTURE-UNWRITTEN` and stops neither `run` nor `merge`.
- The report does not see a value that moves to another column of its row, or a table that moves to another place. A
  heading of the same words with another emphasis is no change.
- A change is not always a fault: a better reading of a table is a change too. Compare the output with the document.

`corpus-baseline/structure-controls/` holds a small page of our own and edits of it. The expected lines were worked
out from the page, not copied from the output: each broken table or heading must give its line, and each harmless edit
must give none. Add a control there for a wrong line that a
nightly run shows. Make a rule fail the run only after its lines prove right on the corpus.

#### A reference from before a rule

The manifest of a reference names the rules that its lists serve in a `# grading <n>` line. A reference with no such line
has no lists for the scans that only Tesseract reads, the numbers and the repeats. The run then prints one `NOTGRADED`
line and grades the words as before. No difference from before the rules becomes an issue.

- A green nightly run publishes its own lists, and the next run grades by every rule.
- A red nightly run publishes no lists. The job `complete` then publishes the old reference again, with the same words
  and the same commit, and puts the lists of the run in its folder `since/`. The next run compares the words with the old
  lists, so every open issue stays open, and grades the newer rules against `since/`.
- `complete` writes nothing when the reference serves every rule, and nothing after a run that failed as a whole.

An issue names the commit of the reference as the last one without the loss. For a newer rule graded against `since/`,
that commit can be older than the run that wrote `since/`.

#### What the check does not see

- The order of the text. A document whose halves change places passes.
- A repeat of up to 30% of the text.
- A repeat in a document with no reading that now has fewer than 10 words.
- A lost word of a scanned page in a PDF that has a text layer of 10 or more words: the layer is its reading.
- A fault of Tesseract itself, because the extractor uses it too.

#### Tokens

A token keeps the combining marks of Thai, Indic, Arabic and Hebrew text and the Japanese prolonged sound mark inside
the word, so a reference from before this change differs for documents in those scripts.

#### Rebaselining

Rebaselining replaces the reference, and the new reference may include the losses of open groups. A rebaseline never
closes an issue by itself. Each group records, for each document, the lost words and the copies of each word that the
reference held, less the copies that did not count: as a word, and in the other reading of a hyphen. A word is back
when the comparison of a run finds none of these copies missing, so `well-known` brings back `wellknown`. The next
complete report grades each open group of the old reference against the words of its run:

- When every document holds every lost word again, the group closes as completed, with a comment that names the new
  reference.
- Else the group stays open, and one comment lists the documents whose words are back, the documents that still lose
  words, and the documents that cannot be graded. A later run with the same result writes nothing.

A document cannot be graded when the run did not read it, or when its group recorded no word list for it: a group filed
before this rule, or a document whose word list is too long for the text of the issue. Such a group stays open until a
person closes it with a reason. In a group filed before this rule, a document that failed to read and reads now cannot
be graded either, and the comment says why. The findings artifact of each shard holds the word lists of the run for
this grading.

#### Tokenizer version

A reference records the tokenizer that built it (`# tokenizer N` in `manifest.tsv`, `TOKENIZER_VERSION` in the script).
`run` refuses a reference with another number, or with none, and fails with a message to rebaseline, so a changed
tokenizer, a rollback included, never reports its token differences as lost words. A reference written before the line
existed is refused too: there is no safe migration, because the old tokens cannot be told from the new ones. Raise
`TOKENIZER_VERSION` whenever a change alters what a token is.

## Features

### Error Handling

- All Bash scripts use `set -euo pipefail`
- All PowerShell scripts use `Set-StrictMode` and error action preferences
- Proper exit codes and error messages
- Usage information for incorrect arguments

### Documentation

- Every script has a descriptive header
- Purpose and usage clearly stated
- Which CI workflow step uses it
- Argument documentation

### Platform Support

- Windows-specific operations via PowerShell (.ps1)
- Unix operations via Bash (.sh)
- Cross-platform scripts detect OS and adjust behavior
- Library path setup scripts handle Windows/Linux/macOS

### Reusability

- `library-paths.sh` (`scripts/lib/`) - Shared by all workflows for native library configuration
- `configure-bindgen-windows.ps1` used by Ruby and Rust
- Common patterns consolidated into single scripts

## Detailed Documentation

For comprehensive workflow-to-script mapping and usage examples, see `SCRIPT_MAPPING.md`.

## Usage in Workflows

### Example: ci-docker.yaml

**Before (inline commands):**

```yaml
- name: Free up disk space
  run: |
    echo "=== Initial disk space ==="
    df -h /
    echo "=== Removing unnecessary packages ==="
    sudo rm -rf /usr/share/dotnet
    # ... 30+ lines of commands ...
```

**After (using script):**

```yaml
- name: Free up disk space
  run: ./scripts/ci/docker/free-disk-space.sh
```

### Example: ci-python.yaml

**Before (inline commands):**

```yaml
- name: Run Python tests
  run: |
    cd packages/python
    if [ "${{ matrix.coverage }}" = "true" ]; then
      uv run pytest -vv --cov=xberg --cov-report=lcov:coverage.lcov ...
    else
      uv run pytest -vv --reruns 1 --reruns-delay 1
    fi
```

**After (using script):**

```yaml
- name: Run Python tests
  run: ./scripts/ci/python/run-tests.sh ${{ matrix.coverage }}
```

## Testing Scripts Locally

You can test scripts locally before running in CI:

```bash
# Test Docker scripts
./scripts/ci/docker/free-disk-space.sh

# Test Python scripts
./scripts/ci/python/clean-artifacts.sh
./scripts/ci/python/run-tests.sh false

# Test Rust scripts
./scripts/ci/rust/run-unit-tests.sh
```

## Shell Compatibility

- **Bash scripts**: Compatible with bash 3.2+ (macOS) and bash 4.0+ (Linux)
- **PowerShell scripts**: Compatible with PowerShell 5.1+ (Windows) and PowerShell Core 7+ (cross-platform)

## Contributing

When adding new CI steps or modifying existing ones:

1. Extract the inline script into a separate file in the appropriate directory
2. Add proper error handling (`set -euo pipefail` for bash)
3. Include descriptive header comments
4. Update `SCRIPT_MAPPING.md` with the new mapping
5. Test the script locally before committing

## Maintenance

Scripts should be reviewed and updated when:

- Updating CI workflow logic
- Changing build tools or versions
- Improving error handling
- Adding new platform support

See each script's header for detailed documentation on its purpose and usage.
