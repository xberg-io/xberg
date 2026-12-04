---
status: accepted
date: 2026-12-04
decision-makers: ["Na'aman Hirschfeld"]
consulted: []
informed: []
amends: ["0017"]
---

# Drop Intel macOS support and raise the ONNX Runtime floor to 1.24

## Context and Problem Statement

Microsoft's last ONNX Runtime build for x86_64 macOS is 1.23.2; 1.24 and later
ship none. pyke dropped its static x86_64-apple-darwin binaries earlier, so the
Intel macOS targets built from the `macos-intel-target` feature, which loaded a
bundled `libonnxruntime.dylib` through `ort-dynamic` and kept a second, older
ORT pin (1.23.2) with its own checksums, vendored licence texts and a
provisioning branch. Node, Ruby, Elixir, PHP, Swift, Java, C#, Dart, the C FFI
and Kotlin had already dropped Intel macOS; only the Python wheel, the CLI
archive, the CLI proxy wheel and the Go FFI library still built for it. ADR-0017
describes the Intel macOS bindings as the consumers of dynamic ORT loading.

## Decision Drivers

* ORT 1.24 and later are needed across the organization and have no x86_64 macOS build.
* One ORT pin is cheaper to provision, verify and license than two.
* GitHub is retiring its last x86_64 macOS runners.

## Considered Options

* Keep Intel macOS on ORT 1.23.2 alongside 1.32.0
* Build Intel macOS without ONNX Runtime features
* Drop Intel macOS

## Decision Outcome

Chosen option: "Drop Intel macOS", because it removes the second ORT pin and the
runner dependency, and the platform no longer has a supported runtime at the
versions the rest of the organization uses. Apple Silicon (`aarch64-apple-darwin`)
is unchanged.

This amends ADR-0017: dynamic ORT loading remains for the CLI release builds and
the Docker images, but the Intel macOS bindings are no longer a consumer of it.

### Consequences

* Good, because every shipped target uses one ORT version.
* Good, because the `macos-intel-target` and `macos-intel` features, the Intel CI legs and the 1.23.2 notices are removed.
* Bad, because Intel Mac users get no prebuilt Python wheel, CLI archive, CLI proxy wheel or Go FFI library and must use the WASM package or build from source without ONNX Runtime support.

### Confirmation

The publish workflow contract tests (`scripts/ci/test_publish_workflow_contracts.py`,
`scripts/ci/test_macos_deployment_target.py`) pin the remaining target and wheel-tag lists,
and the installer tests (`scripts/install.sh`, the ORT staging scripts, the CLI proxies
and the macOS PDFium installer) assert that Intel macOS fails closed before any download.
`alef.toml` sets `[workspace.targets] mac_intel = false`; alef 0.132.8 applies it to the
napi, Ruby, C#, Dart and Elixir target lists, and the generated Go setup command, Dart
loader, e2e project files and the NAPI-RS loader still name Intel macOS until the next
alef release and the next `napi build`.

## Pros and Cons of the Options

### Keep Intel macOS on ORT 1.23.2 alongside 1.32.0

* Good, because Intel Mac users keep prebuilt packages.
* Bad, because two ORT pins, two checksum sets and a runner that GitHub is retiring stay in the release path.

### Build Intel macOS without ONNX Runtime features

* Good, because the platform keeps a prebuilt.
* Bad, because it ships a reduced feature set under the same package names.

### Drop Intel macOS

* Good, because it removes the special case entirely.
* Bad, because it ends Intel Mac prebuilts.
