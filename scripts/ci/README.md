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
- `smoke-test-wheel.sh` - Test wheel installation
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
- A `push` run on main only adds new issues. Only a complete run changes or closes an issue.
- A manual run and the nightly run of one day use the same summary issue for that night.

#### A run that wrote no findings

The workflow passes `--build-outcome` and `--read-outcome` to `report`. The nightly workflow also passes `--test-outcome`, and it reads the outcome of the build from the result of the `build-cli` job, so a failure of any step of that job counts. If the test job of the nightly run failed, the check never starts, and the run issue says "the tests of the word check failed" and links the run. If the job or step that builds the CLI failed, the run issue says "the CLI did not build" and links the run. Each shard of the nightly run uploads `read-outcome.txt` beside its findings: the shard name, a space and how its read step ended. If a step before the read step failed, the outcome is `skipped`, and the run issue names that shard and says its documents were not read. A push run has one shard, and the report reads the outcome of its read step from `--read-outcome`. Any other missing findings file is a lost shard, and the issue counts the shards. A lost word still fails the read step and still reaches the report.

#### Issue body

The reporter writes the body again, in place, each time the group changes. The body always shows the current state:

1. One summary line: the number of documents, the format, the first bad commit with its date, the real words lost
   (with the number of numbers among them), the noise tokens lost, and the trend of the last change.
   If no document of the group lost a real word, the title and the summary line say "lose only OCR noise" and
   the line counts the noise tokens only.
2. A table of the 10 worst documents: document, real words lost, noise lost, and at most 5 example words.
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

> At a1431fc (17 Dec): 3 documents read all their words again: 10075815, 138102346 and nougat_047. None got worse.
> Now 28 documents, 312 real words.

The note says "1 document reads all its words again" for one document and "N documents read all their words again" for more.

A run that changes nothing writes no comment. A group filed in an older form is rewritten once into this form,
with no comment unless a document recovered.

#### Real words and noise

A lost token is a real word or noise, counted apart (`is_noise`). The rule needs no word list for any script but
Latin, so a lost page in any language files:

- A number is real, of any length. The summary line shows how many of the real words are numbers, as `(N numbers)`.
- A token with a letter beside a digit is real: a part number (`PN1042`), unit (`H2O`, `mp3`) or identifier. A mixed-case
  name (`GitHub`, `PostgreSQL`) is real too; case changes do not prove noise.
- A run of Chinese, Japanese (with the prolonged sound mark), Thai, Lao, Khmer, Myanmar or Tibetan text is real at any
  length, but only a run that holds at least one letter of the script: a detached combining mark (a lone Thai tone mark)
  is noise. The tokenizer keeps the combining marks of Thai, Indic, Arabic and Hebrew text inside the token.
- Any other token is noise when it holds an underscore or no letter or digit, repeats a character three times in a row,
  or is a single Latin letter (a single letter of another script is a word).
- A Latin token of 2 or 3 letters is also noise unless `zipf_frequency(token.lower(), language) >= 4.0` for one of
  `en`, `de`, `fr`, `es`, `it`, `pt` and `nl`. Every longer Latin token, and every token of another script, is real.

The package is pinned in `scripts/ci/corpus-baseline/python-requirements.txt`. On a workstation, run
`python3 -m pip install -r scripts/ci/corpus-baseline/python-requirements.txt` before `corpus-baseline.py run`. The test
job and the check job of the workflow install it. The tests that run in one process replace the lists with a small
stand-in, so they need no package.

A noise token is still counted and listed. The example words in the table are the most lost words of a document: words of 4 or more letters first, then shorter
words, then numbers. `findings.json` keeps both counts for each document.

#### Which losses reach an issue

A document that lost words is filed, or kept in a group, only when it lost at least 1 counted token (`counted_weight`,
`MIN_COUNTED_LOSS`). A lost token counts for each occurrence: a word lost 40 times is 40 counted tokens. A real token
counts 1; a run of an unsegmented script counts `max(1, length // 4)` per occurrence, so even a short run counts 1.
Noise never counts, so a document that lost only `Pe`, `ee`, `rrr` or `w_N` opens and grows no issue, though
`findings.json` keeps them.

A document that went through OCR (`ocr` in the manifest of the reference or of the run) also gets credit for the counted
tokens it gained: OCR cuts and joins the same text differently from one build to the next (`Commer` against
`Commercial`), so a gained token offsets a lost one only when it plausibly is the same word, pair by pair (a maximum matching, so each token is used once). Two tokens match when
one is a prefix or suffix of the other and the shorter holds at least 3 letters, or when they are at most two edits
apart and the shorter holds at least 4 letters (combining marks are not letters). Each pair is credited for at most the
occurrences both sides hold, so one gained occurrence does not cancel a word the document lost many times (losing
`invoice` 200 times against one `invoices` still files). These limits mean a shorter OCR loss (for example `Rate` read as
`Ratify`) gets no credit and can still file. The matching does a bounded amount of work (`MAX_MATCH_WORK` comparisons and edges); past that bound, or if it fails, the document gets no credit and its loss files, so the shard is never lost to it. Other documents get no credit.

A document that falls under the filter still fails the check, so an open issue that holds it keeps it and does not call
it recovered; a group whose documents all fall under the filter stays open and makes no recovered claim. A document that does not read, times out or is removed is filed as before. The check itself fails on every
lost word. The tokenizer keeps combining marks inside tokens, so a reference from before this change differs for Thai,
Indic, Arabic and Hebrew documents.

Rebaselining replaces the reference. The next complete report closes every open group tied to the old reference as
`not_planned` (the keep-open behaviour above holds only while the reference is unchanged), and the new reference may
already include the losses of those groups. Record the unresolved regression details of open issues before rebaselining.
A reference records the tokenizer that built it (`# tokenizer N` in `manifest.tsv`, `TOKENIZER_VERSION` in the script).
`run` refuses a reference with another number, or with none, and fails with a message to rebaseline, so a changed
tokenizer, a rollback included, never reports its token differences as lost words. A reference written before the line
existed is refused too: there is no safe migration, because the old tokens cannot be told from the new ones. The first
run after this change fails until one manual run with `rebaseline` replaces the reference. Raise `TOKENIZER_VERSION`
whenever a change alters what a token is.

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
