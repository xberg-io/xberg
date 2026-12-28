"""CLI proxy package."""

from importlib.metadata import PackageNotFoundError, version

try:
    __version__ = version("xberg-cli")
except PackageNotFoundError:
    # A source tree that is not installed has no version, so no release can be resolved from it.
    __version__ = "0.0.0+uninstalled"
