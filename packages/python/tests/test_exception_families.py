"""Check exception-family catches through the built native Python extension."""

import importlib.machinery
import unittest

import xberg
import xberg._xberg as native


class ExceptionFamilyTests(unittest.TestCase):
    """Exercise the public exception family on actual native exceptions."""

    def test_native_io_error_is_catchable_as_xberg_error(self) -> None:
        """Catch a native IoError as XbergError without changing the exception."""
        assert any(native.__file__.endswith(suffix) for suffix in importlib.machinery.EXTENSION_SUFFIXES)
        assert xberg.IoError is native.IoError
        assert xberg.XbergError is native.XbergError
        error = xberg.IoError("shared family contract")
        caught_xberg = None
        try:
            raise error
        except xberg.XbergError as caught:
            caught_xberg = caught
        assert caught_xberg is error


if __name__ == "__main__":
    unittest.main()
