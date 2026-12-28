# sysinfo 0.39.6 iOS, compiler compatibility and cgroup limit patches

Upstream source: [sysinfo v0.39.6](https://github.com/GuillaumeGomez/sysinfo/tree/1bc6ed4f7d0dd03606de572a1531a165438b63ec), commit `1bc6ed4f7d0dd03606de572a1531a165438b63ec`.
The package source is copied byte-for-byte from backport commit `df81bf56cdd0d2a212726bc72b9e7e0a65dcd91b`, except for the cgroup limit backport described below.
The original standalone `Cargo.toml` is retained rather than Cargo's normalized registry manifest.

`xberg-ios-network.patch` is the exact diff from that upstream commit to the backport; its SHA-256 is `3c9aa5c2dbf0ca2363fea1c5b4a52235c9d3b60a08cf4efbb68325ee79929f4f`.
It changes only `src/lib.rs`, `src/unix/mod.rs`, `src/unix/apple/mod.rs`, `src/unix/linux/process.rs`, and `tests/network.rs`.
The backport uses the existing unsupported-network implementation on iOS, where the network APIs used by 0.39 are unavailable, and preserves the 0.39 API and macOS implementation.

Two Linux/Android atomic updates use `try_update`, stabilized in Rust 1.95, instead of its deprecated `fetch_update` alias.
This preserves the declared Rust 1.95 minimum and lets path-patched builds retain `-D warnings` on Rust 1.99 without suppressions.

## cgroup memory limits

`xberg-cgroup-limits.patch` applies on top of that backport and changes only `src/unix/linux/cgroup.rs`; its SHA-256 is `10835e0dd08b1be2e303d4ca1ab338510db15539d15189ae24e23372720657ce`.
It backports upstream commits [`ce09e951`](https://github.com/GuillaumeGomez/sysinfo/commit/ce09e95190a9179e1331ed26f207c3b018f57983) (#1723) and [`515e40d8`](https://github.com/GuillaumeGomez/sysinfo/commit/515e40d86be11dd9ffb4aa073888eb0a03f4dc0b) (#1753).
The base file matches upstream v0.39.6, so the result is the file at `515e40d8` plus one local test, `test_process_limits_when_mount_root_is_process_cgroup`.
`Process::cgroup_limits` now resolves memory cgroup mount points through `/proc/<pid>/mountinfo`; `xet-runtime` uses it to size download buffers.
As upstream, `cgroup_limits` returns `None` when no memory limit applies or a limit cannot be read.

Run the Linux-only tests with `cargo test --lib cgroup` from this directory.

## Package contents and removal

The copy includes 142 upstream package source files, including the MIT license, documentation includes, examples, and tests.
Generated package metadata and lock files, Git ignore metadata, and upstream CI configuration are omitted.

Remove this directory and the Cargo override once the Hugging Face/Xet dependency chain accepts a published sysinfo version with the iOS fix and the cgroup limit changes.
