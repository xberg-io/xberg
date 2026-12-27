# xberg-cli

CLI proxy for [`xberg`](https://github.com/xberg-io/xberg). Installing
this package provides a `xberg` command that runs the native binary bundled in
the platform wheel. Where no wheel carries one, it downloads the binary from the
GitHub release matching this package version and installs it only when its
SHA-256 digest matches the one shipped inside the package.

`XBERG_CLI_VERSION` accepts only that release tag; any other value is refused,
because the package cannot verify another release. Install the `xberg-cli`
version that matches the release you want instead. Set `XBERG_BINARY` to run a
binary you already have.
