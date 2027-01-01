"""Regression cases for translating Alef target exclusions into coverage."""

import runpy
import unittest
from pathlib import Path

supported_languages = runpy.run_path(str(Path(__file__).with_name("check-e2e-fixture-coverage.py")))[
    "supported_languages"
]


class SupportedLanguagesTests(unittest.TestCase):
    def test_unsupported_backend_and_skipped_language_do_not_count(self) -> None:
        crate = {"exclude": {"functions": []}}
        call = {
            "function": "extract",
            "unsupported_in": {"pyo3": "unsupported fixture backend"},
            "skip_languages": ["ruby"],
        }

        assert supported_languages(crate, call, {"python", "ruby", "node"}) == {"node"}

    def test_full_trait_bridge_exclusion_and_php_callback_only_mode(self) -> None:
        crate = {
            "exclude": {"functions": []},
            "trait_bridges": [
                {
                    "register_fn": "register",
                    "unregister_fn": "unregister",
                    "exclude_languages": ["pyo3", "php:callbacks"],
                }
            ],
        }
        languages = {"python", "ruby", "php"}

        assert supported_languages(crate, {"function": "register"}, languages) == {"ruby"}
        assert supported_languages(crate, {"function": "unregister"}, languages) == {"ruby", "php"}


if __name__ == "__main__":
    unittest.main()
