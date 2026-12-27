import runpy
import unittest
from pathlib import Path

CHECKER = runpy.run_path(str(Path(__file__).with_name("check-ffi-stable-abi.py")))
read_abi = CHECKER["read_abi"]
incompatible_changes = CHECKER["incompatible_changes"]

HEADER = """\
#define XBERG_ABI_VERSION 1

enum XbergErrorCode
#if __STDC_VERSION__ >= 202311L
    : int32_t
#endif
{
    XbergErrorNone = 0,
    XbergErrorInvalid = 1,
};
#if __STDC_VERSION__ >= 202311L
typedef enum XbergErrorCode XbergErrorCode;
#else
typedef int32_t XbergErrorCode;
#endif
typedef uint64_t XbergHandle;

typedef struct XbergOcrBackendVTable {
    uintptr_t struct_size;
    void (*free_string)(char *);
    int32_t (*name)(const void *data, char **name);
} XbergOcrBackendVTable;

uint32_t xberg_abi_version(void);
int32_t xberg_register_ocr_backend(const char *name, const struct XbergOcrBackendVTable *vtable);
void xberg_free_result(XbergHandle handle);
XBERG_INTERNAL int32_t xberg_internal(void);
"""
STABLE = ("xberg_abi_version", "xberg_register_ocr_backend", "xberg_free_result")


def config(version=1, stable=STABLE):
    return {"crates": [{"name": "xberg", "ffi": {"abi_version": version, "stable_exports": list(stable)}}]}


class StableABITests(unittest.TestCase):
    def compare(self, header, *, version=1, stable=STABLE):
        return incompatible_changes(read_abi(HEADER, config()), read_abi(header, config(version, stable)))

    def test_should_ignore_parameter_names_layout_and_internal_changes(self):
        changed = (
            HEADER.replace("const char *name", "const char* alias")
            .replace("char **name", "char * *out")
            .replace("XBERG_INTERNAL int32_t", "XBERG_INTERNAL uint32_t")
            .replace("    uintptr_t struct_size;", "    /* field */ uintptr_t struct_size;")
        )
        self.assertEqual(self.compare(changed), [])

    def test_should_reject_exact_type_change_without_version_increment(self):
        changed = HEADER.replace("int32_t xberg_register", "uint32_t xberg_register")
        self.assertEqual(
            self.compare(changed), ["stable function removed or signature changed: xberg_register_ocr_backend"]
        )
        self.assertEqual(self.compare(changed.replace("ABI_VERSION 1", "ABI_VERSION 2"), version=2), [])

    def test_should_check_the_baseline_export_list_when_a_symbol_is_unmarked(self):
        changed = HEADER.replace("void xberg_free_result", "XBERG_INTERNAL void xberg_free_result")
        self.assertEqual(
            self.compare(changed, stable=STABLE[:-1]),
            ["stable function removed or signature changed: xberg_free_result"],
        )

    def test_should_allow_new_exports_enum_values_and_appended_vtable_callbacks(self):
        changed = (
            HEADER.replace("    XbergErrorInvalid = 1,", "    XbergErrorInvalid = 1,\n    XbergErrorExtra = 2,")
            .replace("} XbergOcrBackendVTable;", "    bool (*has_more)(void);\n} XbergOcrBackendVTable;")
            .replace("XBERG_INTERNAL int32_t xberg_internal", "int32_t xberg_internal")
        )
        self.assertEqual(self.compare(changed, stable=(*STABLE, "xberg_internal")), [])

    def test_should_reject_changes_to_stable_scalar_types_and_existing_enum_values(self):
        changed = (
            HEADER.replace("uint64_t XbergHandle", "uintptr_t XbergHandle")
            .replace("typedef int32_t XbergErrorCode", "typedef uint32_t XbergErrorCode")
            .replace("XbergErrorInvalid = 1", "XbergErrorInvalid = 2")
        )
        self.assertEqual(
            self.compare(changed),
            [
                "XbergHandle type changed",
                "XbergErrorCode type or conditional layout changed",
                "XbergErrorCode member removed or value changed: XbergErrorInvalid",
            ],
        )

    def test_should_reject_vtable_field_insertion_and_callback_type_changes(self):
        for changed in (
            HEADER.replace("    void (*free_string)", "    bool (*has_more)(void);\n    void (*free_string)"),
            HEADER.replace("char **name", "const char **name"),
            HEADER.replace("} XbergOcrBackendVTable;", "    uintptr_t data;\n} XbergOcrBackendVTable;"),
        ):
            with self.subTest(header=changed):
                self.assertEqual(
                    self.compare(changed), ["XbergOcrBackendVTable fields changed or callbacks were not appended"]
                )

    def test_should_reject_missing_duplicate_or_marked_stable_declarations(self):
        for changed in (
            HEADER.replace("void xberg_free_result(XbergHandle handle);", ""),
            HEADER + "\nvoid xberg_free_result(XbergHandle handle);\n",
            HEADER.replace("void xberg_free_result", "XBERG_INTERNAL void xberg_free_result"),
        ):
            with self.subTest(header=changed), self.assertRaisesRegex(ValueError, "xberg_free_result"):
                read_abi(changed, config())

    def test_should_distinguish_zero_parameters_from_an_unprototyped_declaration(self):
        changed = HEADER.replace("xberg_abi_version(void)", "xberg_abi_version()")
        with self.assertRaisesRegex(ValueError, "must use void"):
            read_abi(changed, config())

    def test_should_refuse_a_different_or_missing_current_header_version(self):
        for changed in (
            HEADER.replace("ABI_VERSION 1", "ABI_VERSION 2"),
            HEADER.replace("#define XBERG_ABI_VERSION 1", ""),
        ):
            with self.subTest(header=changed), self.assertRaisesRegex(ValueError, "XBERG_ABI_VERSION"):
                read_abi(changed, config())

    def test_should_refuse_a_version_decrease(self):
        higher = read_abi(HEADER.replace("ABI_VERSION 1", "ABI_VERSION 2"), config(version=2))
        self.assertEqual(
            incompatible_changes(higher, read_abi(HEADER, config())), ["ABI version decreased from 2 to 1"]
        )

    def test_should_accept_an_unversioned_baseline_only_for_initial_adoption(self):
        legacy_config = {"crates": [{"name": "xberg", "ffi": {}}]}
        self.assertIsNone(read_abi("", legacy_config, allow_unversioned=True))
        with self.assertRaisesRegex(ValueError, "XBERG_ABI_VERSION"):
            read_abi("", legacy_config)
        with self.assertRaisesRegex(ValueError, "XBERG_ABI_VERSION"):
            read_abi(HEADER, legacy_config, allow_unversioned=True)
