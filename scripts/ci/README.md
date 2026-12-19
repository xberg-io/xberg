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

A lost token is a real word or noise, counted apart. The rule uses the word lists of the `wordfreq` package
(`is_noise`):

- A number is real. The summary line shows how many of the real words are numbers, as `(N numbers)`.
- Any other token is real only when all of these hold. Otherwise it is noise.
  - It is made of letters (any Unicode letter), with an inner apostrophe or hyphen at most.
  - No letter repeats three times in a row.
  - It has more than one letter. A token of one letter is noise in every language, `a` and `I` included.
  - A word of 2 or 3 letters has `zipf_frequency(token.lower(), language) >= 4.0`. A longer word has a value of
    `>= 1.5`. The language is one of `en`, `de`, `fr`, `es`, `it`, `pt` and `nl`.

The package is pinned in `scripts/ci/corpus-baseline/python-requirements.txt`. On a workstation, run
`python3 -m pip install -r scripts/ci/corpus-baseline/python-requirements.txt` before `corpus-baseline.py run`. The test
job and the check job of the workflow install it. The tests that run in one process replace the lists with a small
stand-in, so they need no package.

The word lists contain short strings (`ee`, `rrr`, `coo`) that are rare, so a short token needs a high rating.
A noise token is still counted and listed. The example words in the table are the most lost words of a document: words of 4 or more letters first, then shorter
words, then numbers. `findings.json` keeps both counts for each document.

#### Which losses reach an issue

A document that lost words is filed, or kept in a group, only when it lost at least 2 counted tokens (`is_counted`,
`MIN_COUNTED_LOSS`). A token counts when it is real (`is_noise`) and is a number of 3 digits or more, or a word of 3
letters or more. A word of exactly 3 letters counts only when it is all lower case, all upper case or capitalized. The
shorter tokens (`Pe`, `3h`, `ee`, `04`) are fragments that one OCR pass makes and the next drops, so they never open or
grow an issue, though `findings.json` keeps them. A document that does not read, times out or is removed is filed as
before. The check itself still fails on every lost word.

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
