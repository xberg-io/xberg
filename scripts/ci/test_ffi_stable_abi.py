import re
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
    return {
        "crates": [
            {
                "name": "xberg",
                "ffi": {"abi_version": version, "stable_exports": list(stable)},
            }
        ]
    }


class StableABITests(unittest.TestCase):
    def compare(self, header, *, version=1, stable=STABLE):
        return incompatible_changes(
            read_abi(HEADER, config()), read_abi(header, config(version, stable))
        )

    def test_should_ignore_parameter_names_and_whitespace(self):
        changed = (
            HEADER.replace("const char *name", "const char* alias")
            .replace("char **name", "char * *out")
            .replace(
                "    uintptr_t struct_size;", "    /* field */ uintptr_t struct_size;"
            )
        )
        self.assertEqual(self.compare(changed), [])

    def test_should_reject_narrowed_stable_export_guard(self):
        declaration = "void xberg_free_result(XbergHandle handle);"
        changed = HEADER.replace(
            declaration,
            f"#if defined(XBERG_FEATURE_PDF) && \\\n    defined(XBERG_FEATURE_OCR)\n{declaration}\n#endif",
        )
        self.assertEqual(
            self.compare(changed),
            ["stable function removed or signature/guard changed: xberg_free_result"],
        )
        equivalent_spacing = changed.replace("    defined", "  defined")
        self.assertEqual(
            incompatible_changes(
                read_abi(changed, config()), read_abi(equivalent_spacing, config())
            ),
            [],
        )
        with_empty_else = changed.replace(
            f"{declaration}\n#endif", f"{declaration}\n#else\n#endif"
        )
        self.assertEqual(
            incompatible_changes(
                read_abi(changed, config()), read_abi(with_empty_else, config())
            ),
            [],
        )

    def test_should_reject_loss_of_the_static_embeddings_export(self):
        declaration = "int32_t xberg_embed_texts(void);"
        original_guard = "defined(EMBEDDINGS) || defined(STATIC_EMBEDDINGS)"
        baseline = HEADER + f"#if {original_guard}\n{declaration}\n#endif\n"
        narrowed = baseline.replace(original_guard, "defined(EMBEDDINGS)")
        export_config = config(stable=(*STABLE, "xberg_embed_texts"))
        self.assertEqual(
            incompatible_changes(
                read_abi(baseline, export_config), read_abi(narrowed, export_config)
            ),
            ["stable function removed or signature/guard changed: xberg_embed_texts"],
        )

    def test_should_compare_feature_macros_used_by_stable_guards(self):
        declaration = "int32_t xberg_embed_texts(void);"
        export_config = config(stable=(*STABLE, "xberg_embed_texts"))
        baseline = HEADER + (
            "#define XBERG_FEATURE_EMBEDDINGS 1\n"
            "#define XBERG_FEATURE_STATIC_EMBEDDINGS 1\n"
            "#define XBERG_HAS_EMBEDDINGS "
            "(XBERG_FEATURE_EMBEDDINGS || XBERG_FEATURE_STATIC_EMBEDDINGS)\n"
            "#define XBERG_FEATURE_UNRELATED 1\n"
            f"#if XBERG_HAS_EMBEDDINGS\n{declaration}\n#endif\n"
        )
        old = read_abi(baseline, export_config)
        for changed in (
            re.sub(r"^#define XBERG_FEATURE_(?:STATIC_)?EMBEDDINGS 1\n", "", baseline, flags=re.MULTILINE),
            baseline.replace("XBERG_FEATURE_EMBEDDINGS 1", "XBERG_FEATURE_EMBEDDINGS 0"),
            baseline.replace("#if XBERG_HAS_EMBEDDINGS", "#undef XBERG_HAS_EMBEDDINGS\n#if XBERG_HAS_EMBEDDINGS"),
        ):
            with self.subTest(changed=changed):
                self.assertEqual(
                    incompatible_changes(old, read_abi(changed, export_config)),
                    ["stable function removed or signature/guard changed: xberg_embed_texts"],
                )
        unrelated = baseline.replace("XBERG_FEATURE_UNRELATED 1", "XBERG_FEATURE_UNRELATED 0")
        self.assertEqual(incompatible_changes(old, read_abi(unrelated, export_config)), [])

    def test_should_reject_preprocessor_directives_inside_function_prototypes(self):
        for declaration, conditional in (
            (
                "void xberg_free_result(XbergHandle handle);",
                "void xberg_free_result(XbergHandle handle\n#if defined(EXTENDED)\n, int32_t flags\n#endif\n);",
            ),
            (
                "XBERG_INTERNAL int32_t xberg_internal(void);",
                "XBERG_INTERNAL int32_t xberg_internal(\n#if !defined(EXTENDED)\nvoid\n#endif\n);",
            ),
        ):
            with self.subTest(declaration=declaration), self.assertRaisesRegex(
                ValueError, "preprocessor directive inside function prototype"
            ):
                read_abi(HEADER.replace(declaration, conditional), config())

    def test_should_require_version_bump_for_internal_signature_or_guard_changes(self):
        declaration = "XBERG_INTERNAL int32_t xberg_internal(void);"
        for replacement in (
            "XBERG_INTERNAL uint32_t xberg_internal(void);",
            f"#if defined(XBERG_FEATURE_PDF)\n{declaration}\n#endif",
            "",
        ):
            with self.subTest(replacement=replacement):
                changed = HEADER.replace(declaration, replacement)
                self.assertEqual(
                    self.compare(changed),
                    [
                        "wrapper-internal function removed or signature/guard changed: xberg_internal"
                    ],
                )
                self.assertEqual(
                    self.compare(
                        changed.replace("ABI_VERSION 1", "ABI_VERSION 2"), version=2
                    ),
                    [],
                )

    def test_should_compare_excluded_rust_exports_even_when_headers_do_not_change(self):
        cbindgen = {"export": {"exclude": ["xberg_hidden"]}}
        source = """
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xberg_hidden(data: *const u8, len: usize) -> *mut u8 {
    todo!()
}
"""
        baseline = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=source)
        for changed in (
            source.replace("*const u8", "*mut u8"),
            source.replace("len: usize", "len: u32"),
            source.replace("#[unsafe(no_mangle)]", '#[cfg(feature = "pdf")]\n#[unsafe(no_mangle)]'),
            "",
        ):
            with self.subTest(source=changed):
                current = read_abi(
                    HEADER,
                    config(),
                    cbindgen=cbindgen,
                    rust_source=changed,
                    additional_excluded=tuple(baseline.excluded_functions),
                )
                self.assertEqual(
                    incompatible_changes(baseline, current),
                    ["header-excluded function removed or signature/guard changed: xberg_hidden"],
                )
                bumped = read_abi(
                    HEADER.replace("ABI_VERSION 1", "ABI_VERSION 2"),
                    config(version=2),
                    cbindgen=cbindgen,
                    rust_source=changed,
                )
                self.assertEqual(incompatible_changes(baseline, bumped), [])

    def test_should_track_old_exclusions_when_the_config_changes(self):
        source = '#[unsafe(no_mangle)]\npub extern "C" fn xberg_hidden() -> u32 { 0 }'
        baseline = read_abi(
            HEADER,
            config(),
            cbindgen={"export": {"exclude": ["xberg_hidden"]}},
            rust_source=source,
        )
        current = read_abi(
            HEADER,
            config(),
            cbindgen={"export": {"exclude": []}},
            rust_source=source.replace("u32", "u64"),
            additional_excluded=tuple(baseline.excluded_functions),
        )
        self.assertEqual(
            incompatible_changes(baseline, current),
            ["header-excluded function removed or signature/guard changed: xberg_hidden"],
        )

    def test_should_compare_effective_excluded_export_names(self):
        cbindgen = {"export": {"exclude": ["xberg_hidden"]}}
        source = '#[unsafe(no_mangle)]\npub extern "C" fn xberg_hidden() -> u32 { 0 }'
        baseline = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=source)
        for attribute in (
            '#[export_name = "xberg_renamed"]',
            '#[unsafe(export_name = "xberg_renamed")]',
            '#[unsafe ( export_name = "xberg_renamed" )]',
        ):
            with self.subTest(attribute=attribute):
                renamed = source.replace("#[unsafe(no_mangle)]", attribute)
                current = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=renamed)
                self.assertEqual(
                    incompatible_changes(baseline, current),
                    ["header-excluded function removed or signature/guard changed: xberg_hidden"],
                )
                self.assertIn("xberg_renamed", current.excluded_functions)
                same_name = renamed.replace("xberg_renamed", "xberg_hidden")
                self.assertEqual(
                    incompatible_changes(
                        baseline, read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=same_name)
                    ),
                    [],
                )

    def test_should_recognize_spaced_unsafe_attributes_and_guards(self):
        cbindgen = {"export": {"exclude": ["xberg_hidden"]}}
        source = '#[cfg(feature = "pdf")]\n#[unsafe(no_mangle)]\npub extern "C" fn xberg_hidden() -> u32 { 0 }'
        baseline = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=source)
        spaced = source.replace("unsafe(no_mangle)", "unsafe ( no_mangle )")
        self.assertEqual(
            incompatible_changes(baseline, read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=spaced)),
            [],
        )
        renamed = spaced.replace("unsafe ( no_mangle )", 'unsafe ( export_name = "xberg_renamed" )')
        current = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=renamed)
        self.assertIn("xberg_renamed", current.excluded_functions)
        self.assertEqual(
            incompatible_changes(baseline, current),
            ["header-excluded function removed or signature/guard changed: xberg_hidden"],
        )
        conditional = spaced.replace(
            "#[unsafe ( no_mangle )]",
            '#[cfg_attr(feature = "pdf", unsafe ( export_name = "xberg_renamed" ))]\n#[unsafe ( no_mangle )]',
        )
        with self.assertRaisesRegex(ValueError, "conditional excluded Rust export name"):
            read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=conditional)
        malformed = spaced.replace("no_mangle", 'export_name = concat!("xberg_", "renamed")')
        with self.assertRaisesRegex(ValueError, "unrecognized excluded Rust export name"):
            read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=malformed)

    def test_should_preserve_guards_across_literal_and_nested_attribute_brackets(self):
        cbindgen = {"export": {"exclude": ["xberg_hidden"]}}
        source = (
            '#[cfg(feature = "pdf")]\n#[unsafe(no_mangle)]\n'
            'pub extern "C" fn xberg_hidden() -> u32 { 0 }'
        )
        baseline = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=source)
        for attribute in (
            '#[doc = "An unmatched [ bracket"]',
            '#[doc = r##"A ] and [ in a raw string"##]',
            r'#[doc = "An escaped \" quote and [ bracket"]',
            '#[custom([a, [b, [c]]])]',
            '# [doc = "A bracket [ with spaced delimiters"]',
        ):
            with self.subTest(attribute=attribute):
                guarded = source.replace("#[unsafe(no_mangle)]", f"{attribute}\n#[unsafe(no_mangle)]")
                current = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=guarded)
                self.assertIn("xberg_hidden", current.excluded_functions)
                self.assertEqual(incompatible_changes(baseline, current), [])
                unguarded = guarded.replace('#[cfg(feature = "pdf")]\n', "")
                self.assertEqual(
                    incompatible_changes(baseline, read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=unguarded)),
                    ["header-excluded function removed or signature/guard changed: xberg_hidden"],
                )
        with self.assertRaisesRegex(ValueError, "unterminated Rust attribute"):
            read_abi(
                HEADER, config(), cbindgen=cbindgen,
                rust_source=source.replace("#[unsafe(no_mangle)]", '#[doc = "unfinished"\n#[unsafe(no_mangle)]'),
            )

    def test_should_reject_conditional_excluded_parameters(self):
        cbindgen = {"export": {"exclude": ["xberg_hidden"]}}
        source = (
            '#[unsafe(no_mangle)]\n'
            'pub extern "C" fn xberg_hidden(first: u32, out: *mut u32) -> u32 { 0 }'
        )
        baseline = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=source)
        for attribute in ('#[cfg(feature = "pdf")]', '#[cfg_attr(unix, cfg(feature = "pdf"))]'):
            with self.subTest(attribute=attribute), self.assertRaisesRegex(
                ValueError, "conditional excluded Rust parameter"
            ):
                changed = source.replace("out:", f"{attribute} out:")
                read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=changed)
        # Text in comments and attribute strings is not a conditional attribute.
        documented = source.replace("out:", '/* #[cfg(unix)] */ #[doc = "#[cfg(unix)]"] out:')
        self.assertEqual(
            incompatible_changes(
                baseline, read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=documented)
            ),
            [],
        )

    def test_should_reject_conditional_excluded_export_names(self):
        source = (
            '#[cfg_attr(feature = "pdf", unsafe(export_name = "xberg_renamed"))]\n'
            '#[unsafe(no_mangle)]\npub extern "C" fn xberg_hidden() -> u32 { 0 }'
        )
        with self.assertRaisesRegex(ValueError, "conditional excluded Rust export name"):
            read_abi(
                HEADER,
                config(),
                cbindgen={"export": {"exclude": ["xberg_hidden"]}},
                rust_source=source,
            )

    def test_should_reject_excluded_exports_in_nested_scopes(self):
        source = '#[unsafe(no_mangle)]\npub extern "C" fn xberg_hidden() -> u32 { 0 }'
        cbindgen = {"export": {"exclude": ["xberg_hidden"]}}
        baseline = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=source)
        self.assertIn("xberg_hidden", baseline.excluded_functions)
        for module in (
            f"mod nested {{\n{source}\n}}",
            f"ignore_export!(\n{source}\n);",
            f"ignore_export![\n{source}\n];",
            f'#[cfg(feature = "pdf")]\nmod nested {{\n{source}\n}}',
            f'#[cfg_attr(feature = "pdf", cfg(feature = "ocr"))]\nmod nested {{\n{source}\n}}',
        ):
            with self.subTest(module=module), self.assertRaisesRegex(
                ValueError, "nested excluded Rust export"
            ):
                read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=module)

    def test_should_reject_crate_conditional_excluded_exports(self):
        source = '#[unsafe(no_mangle)]\npub extern "C" fn xberg_hidden() -> u32 { 0 }'
        cbindgen = {"export": {"exclude": ["xberg_hidden"]}}
        for attribute in (
            '#![cfg(feature = "pdf")]',
            '#![allow(dead_code)] #![cfg_attr(feature = "pdf", cfg(feature = "ocr"))]',
        ):
            with self.subTest(attribute=attribute), self.assertRaisesRegex(
                ValueError, "crate-level conditional excluded Rust export"
            ):
                read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=f"{attribute}\n{source}")

    def test_should_ignore_crate_cfg_in_comments_and_literals(self):
        source = '#[unsafe(no_mangle)]\npub extern "C" fn xberg_hidden() -> u32 { 0 }'
        cbindgen = {"export": {"exclude": ["xberg_hidden"]}}
        prefix = '''
/* #![cfg(feature = "pdf")] */
const EXAMPLE: &str = r###"
#![cfg_attr(feature = "pdf", cfg(feature = "ocr"))]
"###;
mod unrelated {
    #![cfg(feature = "pdf")]
}
'''
        baseline = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=source)
        current = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=prefix + source)
        self.assertIn("xberg_hidden", current.excluded_functions)
        self.assertEqual(incompatible_changes(baseline, current), [])

    def test_should_ignore_commented_and_quoted_excluded_definitions(self):
        cbindgen = {"export": {"exclude": ["xberg_hidden"]}}
        source = '''
/*
  /* Nested comment with [ brackets and "quotes". */
  #[unsafe(no_mangle)]
  pub extern "C" fn xberg_hidden() -> u32 { 0 }
*/
const EXAMPLE: &str = r###"
#[unsafe(no_mangle)]
pub extern "C" fn xberg_hidden() -> u32 { 0 }
"###;
'''
        baseline = read_abi(
            HEADER, config(), cbindgen=cbindgen,
            rust_source='#[unsafe(no_mangle)]\npub extern "C" fn xberg_hidden() -> u32 { 0 }',
        )
        current = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=source)
        self.assertEqual(
            incompatible_changes(baseline, current),
            ["header-excluded function removed or signature/guard changed: xberg_hidden"],
        )
        self.assertEqual(current.excluded_functions, {})

    def test_should_preserve_excluded_export_guards_across_rust_comments(self):
        cbindgen = {"export": {"exclude": ["xberg_hidden"]}}
        source = """
#[cfg(feature = "unrelated")]
pub fn unrelated() {}

/// A comment containing #[cfg(feature = "example")].
#[unsafe(no_mangle)]
pub extern "C" fn xberg_hidden() -> u32 { 0 }
"""
        baseline = read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=source)
        for guard in (
            '#[cfg(feature = "pdf")]',
            '#[cfg_attr(\n    feature = "pdf",\n    allow(dead_code)\n)]',
        ):
            with self.subTest(guard=guard):
                changed = source.replace(
                    "/// A comment",
                    f'{guard}\n\n/** A block [ comment with "quotes" /* nested */. */\n/// A comment',
                )
                current = read_abi(
                    HEADER, config(), cbindgen=cbindgen, rust_source=changed
                )
                self.assertEqual(
                    incompatible_changes(baseline, current),
                    [
                        "header-excluded function removed or signature/guard changed: xberg_hidden"
                    ],
                )
        # Documentation and attributes on the previous item do not guard this export.
        documented = source.replace(
            "/// A comment", "/** Another comment. */\n\n/// A comment"
        )
        self.assertEqual(
            incompatible_changes(
                baseline,
                read_abi(HEADER, config(), cbindgen=cbindgen, rust_source=documented),
            ),
            [],
        )

    def test_should_compare_nested_conditional_branches_conservatively(self):
        declaration = "XBERG_INTERNAL int32_t xberg_internal(void);"
        guarded = HEADER.replace(
            declaration,
            f"#ifdef TARGET\n#if defined(ONE)\n#elif defined(TWO)\n{declaration}\n#else\n#endif\n#endif",
        )
        changed = guarded.replace("defined(ONE)", "defined(OTHER)")
        self.assertEqual(
            incompatible_changes(
                read_abi(guarded, config()), read_abi(changed, config())
            ),
            [
                "wrapper-internal function removed or signature/guard changed: xberg_internal"
            ],
        )

    def test_should_reject_exact_type_change_without_version_increment(self):
        changed = HEADER.replace("int32_t xberg_register", "uint32_t xberg_register")
        self.assertEqual(
            self.compare(changed),
            [
                "stable function removed or signature/guard changed: xberg_register_ocr_backend"
            ],
        )
        self.assertEqual(
            self.compare(changed.replace("ABI_VERSION 1", "ABI_VERSION 2"), version=2),
            [],
        )

    def test_should_check_the_baseline_export_list_when_a_symbol_is_unmarked(self):
        changed = HEADER.replace(
            "void xberg_free_result", "XBERG_INTERNAL void xberg_free_result"
        )
        self.assertEqual(
            self.compare(changed, stable=STABLE[:-1]),
            ["stable function removed or signature/guard changed: xberg_free_result"],
        )

    def test_should_allow_new_exports_enum_values_and_appended_vtable_callbacks(self):
        changed = (
            HEADER.replace(
                "    XbergErrorInvalid = 1,",
                "    XbergErrorInvalid = 1,\n    XbergErrorExtra = 2,",
            )
            .replace(
                "} XbergOcrBackendVTable;",
                "    bool (*has_more)(void);\n} XbergOcrBackendVTable;",
            )
            .replace("XBERG_INTERNAL int32_t xberg_internal", "int32_t xberg_internal")
        )
        self.assertEqual(self.compare(changed, stable=(*STABLE, "xberg_internal")), [])

    def test_should_reject_changes_to_stable_scalar_types_and_existing_enum_values(
        self,
    ):
        changed = (
            HEADER.replace("uint64_t XbergHandle", "uintptr_t XbergHandle")
            .replace(
                "typedef int32_t XbergErrorCode", "typedef uint32_t XbergErrorCode"
            )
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

    def test_should_compare_scalar_availability(self):
        handle = "typedef uint64_t XbergHandle;"
        hidden_handle = HEADER.replace(handle, f"#if 0\n{handle}\n#endif")
        self.assertEqual(self.compare(hidden_handle), ["XbergHandle availability changed"])

        hidden_error = HEADER.replace(
            "enum XbergErrorCode\n", "#if 0\nenum XbergErrorCode\n", 1
        ).replace(handle, f"#endif\n{handle}")
        self.assertEqual(self.compare(hidden_error), ["XbergErrorCode availability changed"])

        alias_condition = "#if __STDC_VERSION__ >= 202311L\ntypedef enum XbergErrorCode"
        changed_alias_guard = HEADER.replace(
            alias_condition,
            "#if __STDC_VERSION__ >= 202311L && ENABLE_ENUM_ALIAS\ntypedef enum XbergErrorCode",
        )
        self.assertIn("XbergErrorCode availability changed", self.compare(changed_alias_guard))

    def test_should_reject_vtable_field_insertion_and_callback_type_changes(self):
        for changed in (
            HEADER.replace(
                "    void (*free_string)",
                "    bool (*has_more)(void);\n    void (*free_string)",
            ),
            HEADER.replace("char **name", "const char **name"),
            HEADER.replace(
                "} XbergOcrBackendVTable;",
                "    uintptr_t data;\n} XbergOcrBackendVTable;",
            ),
        ):
            with self.subTest(header=changed):
                self.assertEqual(
                    self.compare(changed),
                    [
                        "XbergOcrBackendVTable fields changed or callbacks were not appended"
                    ],
                )

    def test_should_compare_vtable_availability(self):
        declaration = "typedef struct XbergOcrBackendVTable {"
        end = "} XbergOcrBackendVTable;"
        guarded = HEADER.replace(declaration, f"#if defined(PDF)\n{declaration}").replace(
            end, f"{end}\n#endif"
        )
        baseline = read_abi(guarded, config())
        self.assertEqual(
            incompatible_changes(
                baseline, read_abi(guarded.replace("defined(PDF)", "defined(OCR)"), config())
            ),
            ["XbergOcrBackendVTable availability changed"],
        )
        self.assertEqual(
            incompatible_changes(baseline, read_abi(HEADER, config())),
            ["XbergOcrBackendVTable availability changed"],
        )
        conditional_field = HEADER.replace(
            "    void (*free_string)(char *);",
            "#if defined(PDF)\n    void (*free_string)(char *);\n#endif",
        )
        with self.assertRaisesRegex(ValueError, "conditional XbergOcrBackendVTable fields"):
            read_abi(conditional_field, config())

    def test_should_reject_missing_duplicate_or_marked_stable_declarations(self):
        for changed in (
            HEADER.replace("void xberg_free_result(XbergHandle handle);", ""),
            HEADER + "\nvoid xberg_free_result(XbergHandle handle);\n",
            HEADER.replace(
                "void xberg_free_result", "XBERG_INTERNAL void xberg_free_result"
            ),
        ):
            with (
                self.subTest(header=changed),
                self.assertRaisesRegex(ValueError, "xberg_free_result"),
            ):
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
            with (
                self.subTest(header=changed),
                self.assertRaisesRegex(ValueError, "XBERG_ABI_VERSION"),
            ):
                read_abi(changed, config())

    def test_should_refuse_a_version_decrease(self):
        higher = read_abi(
            HEADER.replace("ABI_VERSION 1", "ABI_VERSION 2"), config(version=2)
        )
        self.assertEqual(
            incompatible_changes(higher, read_abi(HEADER, config())),
            ["ABI version decreased from 2 to 1"],
        )

    def test_should_accept_an_unversioned_baseline_only_for_initial_adoption(self):
        legacy_config = {"crates": [{"name": "xberg", "ffi": {}}]}
        self.assertIsNone(read_abi("", legacy_config, allow_unversioned=True))
        with self.assertRaisesRegex(ValueError, "XBERG_ABI_VERSION"):
            read_abi("", legacy_config)
        with self.assertRaisesRegex(ValueError, "XBERG_ABI_VERSION"):
            read_abi(HEADER, legacy_config, allow_unversioned=True)
