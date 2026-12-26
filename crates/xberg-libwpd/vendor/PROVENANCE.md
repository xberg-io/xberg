# Vendored sources: provenance

This directory vendors the upstream C++ sources this crate builds from, as
**compressed `.tar.gz` archives committed in-tree**. `build.rs` extracts all
three archives into `OUT_DIR` at build time (sha256-verifying the two upstream
archives against constants it carries), then compiles the result via the `cc`
crate. `cargo build -p xberg-libwpd` never needs network access or a system
boost install.

## librevenge 0.0.7

- Archive: `vendor/librevenge-0.0.7.tar.gz`
- Source: `https://downloads.sourceforge.net/project/libwpd/librevenge/librevenge-0.0.7/librevenge-0.0.7.tar.gz`
  (mirror: `https://netcologne.dl.sourceforge.net/project/libwpd/librevenge/librevenge-0.0.7/librevenge-0.0.7.tar.gz`)
- SHA-256: `0b1b6e777bf2de9a73043dd3aeaebc22223b29d42a975f748f94c5ced50a95ab`
- Verified against this pin (encoded as a constant in `build.rs`) before
  extraction, both when this archive was vendored and again on every build.
- Vendored under the MPL-2.0 arm of its dual MPL-2.0/LGPL-2.1 licensing.
  `COPYING.MPL` and `COPYING.LGPL` are both carried over unmodified from the
  tarball; the crate itself is built against MPL-2.0.
- The archive is the upstream release tarball, byte for byte; `build.rs`
  compiles `src/lib/` and includes `inc/`.
- Cross-check: Arch Linux, Homebrew and Fedora pin the `.tar.xz` of the same
  release (Arch Linux and Homebrew by SHA-256
  `8ffaf60e29ba53a2becb662502987044d718cd5a79ee0dee173a8839b0f31360`, Fedora by
  SHA-512; the SourceForge download matched), and that archive extracts to the
  same tree as this `.tar.gz`.

## libwpd 0.10.3+git95274434

- Archive: `vendor/libwpd-0.10.3+git95274434.tar.gz`
- Source: <https://sourceforge.net/p/libwpd/code/ci/9527443461576d59797249197fbb9f2b96888f1c/tree/>
- SHA-256: `c3a57bdbf915bb8c7f8409316f61bf9370e7b8cb7cfa479bd17eb4749915dabc`
- **Unreleased snapshot** of upstream `master` at commit
  `9527443461576d59797249197fbb9f2b96888f1c` (2026-12-01). Its `NEWS` describes
  0.10.4, but upstream has not tagged or published that release. Replace this
  archive with the 0.10.4 release tarball once it exists.
- Produced from a clone of `https://git.code.sf.net/p/libwpd/code`:

  ```sh
  git archive --format=tar --prefix=libwpd-0.10.3+git95274434/ \
      9527443461576d59797249197fbb9f2b96888f1c | gzip -n -9 > libwpd-0.10.3+git95274434.tar.gz
  ```

  The compressed bytes depend on the gzip implementation; compare the
  uncompressed tar when reproducing.
- Verified against the SHA-256 pin (a constant in `build.rs`) on every build.
- Vendored under the MPL-2.0 arm of its dual MPL-2.0/LGPL-2.1 licensing, same
  as librevenge. `COPYING.MPL` and `COPYING.LGPL` are carried over unmodified.

`build.rs` patches the extracted copy of this snapshot, never the archive (see
`build_wpd_patches.rs`): a `<cstddef>` include in `WPXTable.h`, an integer cast
in `WP6GeneralTextPacket.cpp`, and the WP 4.2 and WP 1.x detection in
`WP1Heuristics.cpp`, `WP42Heuristics.cpp` and `libwpd_internal.cpp`, which
otherwise rejects documents that 0.10.3 read, and a limit of 64 nested
sub-documents in `WPXContentListener.cpp` and `WP6StylesListener.cpp`.

## boost (header subset)

- Archive: `vendor/boost-subset.tar.gz`
- SHA-256: `802ee17c5e380efbcbb696468ee3c7090aa409db89c2063b4c9b8d3e3aff1e08`
- sha256-verified by `build.rs` at extract time, same as the two upstream
  archives above. It isn't a third-party download — it's a build artifact of the
  `bcp` command below, produced and committed by us — but it's pinned anyway so
  an accidental corruption of the committed archive fails the build loudly.
- Extracting the archive reproduces the exact `vendor/boost/` layout this
  crate previously carried unzipped: a top-level `boost/` directory containing
  the `bcp` output tree (so the extracted include root is `<archive
  root>/boost`, i.e. `boost/boost/version.hpp` etc. once extracted).
- Version: 1.90.0 (Homebrew `boost` formula, `/opt/homebrew/Cellar/boost/1.90.0_1`),
  used as the `--boost=` source tree for `bcp`.
- Tool: `bcp` 1.90.0, installed via `brew install boost-bcp`.
- Commands used to compute the exact transitive closure of headers actually
  needed (three invocations, merged into the same output tree — the first pass
  per the task's suggested module list left a few headers uncovered because
  `bcp`'s `serialization`/`base64_from_binary.hpp` module args don't pull in
  every `archive::iterators` adapter header these files include directly, and
  `algorithm/string.hpp` isn't a transitive dependency of
  `spirit`/`archive`/`serialization` at all. Each gap was found empirically:
  `cargo build -p xberg-libwpd` failed on one missing header at a time
  (`boost/algorithm/string.hpp`, then
  `boost/archive/iterators/binary_from_base64.hpp`), each fixed by an
  additional targeted `bcp` pass, ending in a clean build):

  ```sh
  bcp --boost=/opt/homebrew/Cellar/boost/1.90.0_1/include \
      spirit archive/iterators/base64_from_binary.hpp serialization version.hpp \
      vendor/boost

  bcp --boost=/opt/homebrew/Cellar/boost/1.90.0_1/include \
      algorithm/string.hpp \
      vendor/boost

  bcp --boost=/opt/homebrew/Cellar/boost/1.90.0_1/include \
      archive/iterators/binary_from_base64.hpp \
      archive/iterators/remove_whitespace.hpp \
      archive/iterators/transform_width.hpp \
      vendor/boost
  ```

  (`bcp`'s output nests everything under a `boost/` directory, so the result
  landed at `vendor/boost/boost/...`.)
- Rationale for the module list: librevenge/libwpd's actual `#include
  <boost/...>` lines (verified by grepping `src/lib/` in both trees) are
  `boost/algorithm/string.hpp`, `boost/archive/iterators/base64_from_binary.hpp`,
  `boost/archive/iterators/binary_from_base64.hpp`,
  `boost/archive/iterators/remove_whitespace.hpp`,
  `boost/archive/iterators/transform_width.hpp`, and
  `boost/spirit/include/qi.hpp`. Only the header-only `archive::iterators`
  adapters are used (not full `boost::archive`/object serialization), but
  `bcp`'s `serialization`/`archive/iterators/base64_from_binary.hpp` module
  arguments pull in exactly that closure, matching what the task asked for.
  `spirit` is what pulls in the bulk of the tree (`phoenix`, `fusion`, `mpl`,
  `proto`, etc.) since `boost::spirit::qi` is a template-metaprogramming
  parser-combinator library.
- No fallback was needed: `bcp` was available after `brew install boost-bcp`.
- Result: `vendor/boost/boost/` (~61 MB, ~4500 header files), all header-only.
  Nothing under it requires a separately-compiled/linked boost library — the
  only boost usage in librevenge/libwpd is header-only (`spirit::qi`,
  `algorithm::string`, and the `archive::iterators` base64 codec adapters).
- `boost/version.hpp` (`BOOST_LIB_VERSION "1_90"`) is present, per the required
  headers this crate's build previously probed for on the system
  (`find_boost_include` in the old `build.rs`).
