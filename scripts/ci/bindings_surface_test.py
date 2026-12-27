"""Tests for `bindings_surface.py`."""

import importlib.util
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("bindings_surface", Path(__file__).with_name("bindings_surface.py"))
assert SPEC and SPEC.loader
bindings_surface = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(bindings_surface)


def config(**languages: dict) -> dict:
    crate = {name: {"features": ["pdf", "ocr"]} for name in ("ffi", *bindings_surface.FFI_HOSTS)}
    for name, table in languages.items():
        crate[name] = {**crate.get(name, {}), **table}
    return {"workspace": {"languages": [*crate, "jni"]}, "crates": [crate]}


def allow(*names: str, reason: str = "because") -> dict:
    return {"allow": [{"languages": ["go"], "key": "exclude_functions", "names": list(names), "reason": reason}]}


class BindingSurface(unittest.TestCase):
    def test_matching_features_and_reviewed_exclusions_pass(self) -> None:
        surface = config(go={"exclude_functions": ["rerank"]})
        assert bindings_surface.check(surface, allow("rerank")) == []

    def test_a_host_feature_list_that_differs_from_ffi_fails(self) -> None:
        surface = config(zig={"features": ["pdf", "heic"]})
        assert bindings_surface.check(surface, {}) == [
            "[crates.zig].features lacks ocr",
            "[crates.zig].features adds heic",
        ]

    def test_dart_bridge_features_use_the_dart_manifest(self) -> None:
        manifest = {"features": {"dart-only": [], "pdf": []}}
        bridge = """
            // For example, #[cfg(feature = "not-a-guard")]
            #[cfg(all(
                feature = "pdf",
                any(feature = "dart-only", not(target_arch = "wasm32")),
            ))]
            fn supported() {}
        """
        assert bindings_surface.dart_feature_problems(manifest, bridge) == []
        stale = bridge.replace('feature = "dart-only"', 'feature = "old-name"')
        assert bindings_surface.dart_feature_problems(manifest, stale) == [
            "Dart Rust bridge uses undeclared Cargo feature: old-name"
        ]

    def test_dart_bridge_checks_nested_and_conditional_guards(self) -> None:
        manifest = {"features": {"pdf": []}}
        bridge = """
            #[cfg_attr(feature = "pdf", cfg(any(feature = "old", feature = "older")))]
            fn conditional() {}
        """
        assert bindings_surface.dart_feature_problems(manifest, bridge) == [
            "Dart Rust bridge uses undeclared Cargo feature: old",
            "Dart Rust bridge uses undeclared Cargo feature: older",
        ]
        with self.assertRaises(ValueError):
            bindings_surface.dart_feature_problems(manifest, '#[cfg(all(feature = "pdf")')

    def test_an_exclusion_without_an_allowlist_entry_fails(self) -> None:
        surface = config(go={"exclude_functions": ["rerank"]})
        assert bindings_surface.check(surface, {}) == ["unreviewed exclusion [crates.go].exclude_functions: rerank"]

    def test_an_entry_without_a_reason_fails(self) -> None:
        surface = config(go={"exclude_functions": ["rerank"]})
        assert bindings_surface.check(surface, allow("rerank", reason=" ")) == [
            "allowlist: go.exclude_functions.rerank has no reason"
        ]

    def test_a_stale_allowlist_entry_fails(self) -> None:
        assert bindings_surface.check(config(), allow("rerank")) == [
            "stale allowlist entry go.exclude_functions: rerank"
        ]

    def test_a_name_covered_by_the_shared_exclusions_fails(self) -> None:
        surface = config(exclude={"functions": ["rerank"]}, go={"exclude_functions": ["rerank"]})
        assert bindings_surface.check(surface, allow("rerank")) == [
            "[crates.go].exclude_functions: rerank is already in [crates.exclude]"
        ]

    def test_a_name_every_language_repeats_fails(self) -> None:
        languages = ["ffi", *bindings_surface.FFI_HOSTS]
        surface = config(**{language: {"exclude_functions": ["rerank"]} for language in languages})
        allowlist = allow("rerank")
        allowlist["allow"][0]["languages"] = languages
        assert bindings_surface.check(surface, allowlist) == [
            "every binding language excludes rerank: move it to [crates.exclude].functions"
        ]

    def test_rust_reference_exception_requires_one_exact_language_group(self) -> None:
        languages = ["ffi", *bindings_surface.FFI_HOSTS]
        surface = config(**{language: {"exclude_functions": ["rerank"]} for language in languages})
        row = {**allow("rerank")["allow"][0], "languages": languages, "keep_in_rust_reference": True}
        assert bindings_surface.check(surface, {"allow": [row]}) == []

        mismatches = [languages[:-1], [*languages, "jni"], [*languages, languages[0]]]
        for annotated in mismatches:
            with self.subTest(languages=annotated):
                problems = bindings_surface.check(surface, {"allow": [{**row, "languages": annotated}]})
                assert (
                    "allowlist: keep_in_rust_reference requires a nonempty exclude_functions row "
                    "with exactly the binding languages that have their own surface"
                ) in problems
                assert "every binding language excludes rerank: move it to [crates.exclude].functions" in problems

    def test_rust_reference_exception_still_rejects_stale_and_globally_excluded_entries(self) -> None:
        languages = ["ffi", *bindings_surface.FFI_HOSTS]
        row = {**allow("rerank")["allow"][0], "languages": languages, "keep_in_rust_reference": True}
        surface = config(**{language: {"exclude_functions": ["rerank"]} for language in languages})
        crate = surface["crates"][0]
        crate["go"]["exclude_functions"] = []
        assert bindings_surface.check(surface, {"allow": [row]}) == [
            "stale allowlist entry go.exclude_functions: rerank"
        ]

        crate["go"]["exclude_functions"] = ["rerank"]
        crate["exclude"] = {"functions": ["rerank"]}
        assert bindings_surface.check(surface, {"allow": [row]}) == [
            f"[crates.{language}].exclude_functions: rerank is already in [crates.exclude]"
            for language in sorted(languages)
        ]

    def test_a_name_only_some_languages_share_passes(self) -> None:
        surface = config(go={"exclude_functions": ["rerank"]}, java={"exclude_functions": ["rerank"]})
        allowlist = allow("rerank")
        allowlist["allow"][0]["languages"] = ["go", "java"]
        assert bindings_surface.check(surface, allowlist) == []

    def test_a_trait_bridge_exclusion_needs_an_allowlist_entry(self) -> None:
        surface = config()
        surface["crates"][0]["trait_bridges"] = [{"trait_name": "Renderer", "exclude_languages": ["php"]}]
        assert bindings_surface.check(surface, {}) == ["unreviewed exclusion [crates.php].trait_bridges: Renderer"]


if __name__ == "__main__":
    unittest.main()
