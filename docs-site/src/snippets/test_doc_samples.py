"""Static checks of hand-written documentation samples against the code they describe."""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SNIPPETS = ROOT / "docs-site/src/snippets"


def read(path: str) -> str:
    return (ROOT / path).read_text(encoding="utf-8")


def snippet(path: str) -> str:
    return (SNIPPETS / path).read_text(encoding="utf-8")


class McpClientSamples(unittest.TestCase):
    RAW_JSON_RPC = (
        "csharp/mcp_custom_client.md",
        "go/mcp/mcp_custom_client.md",
        "java/mcp/mcp_client.md",
        "python/mcp/mcp_langchain_integration.md",
        "ruby/mcp/mcp_custom_client.md",
        "rust/mcp/mcp_custom_client.md",
        "typescript/mcp/mcp_custom_client.md",
    )
    SDK = ("python/mcp/mcp_custom_client.md", "python/mcp/mcp_http_client.md")

    def test_extract_takes_a_required_input(self) -> None:
        params = read("crates/xberg/src/mcp/params.rs")
        body = params.split("pub struct ExtractParams {")[1].split("\n}")[0]
        self.assertIn("    pub input: serde_json::Value,", body)
        self.assertNotIn("pub path:", body)

    def test_raw_clients_run_a_full_session(self) -> None:
        for path in self.RAW_JSON_RPC:
            with self.subTest(path=path):
                text = snippet(path)
                for needed in ("jsonrpc", "initialize", "notifications/initialized", "protocolVersion", "tools/call"):
                    self.assertIn(needed, text)
                self.assertNotRegex(text, r"\bparameters =")

    def test_every_client_passes_an_input(self) -> None:
        for path in self.RAW_JSON_RPC + self.SDK:
            with self.subTest(path=path):
                text = snippet(path)
                self.assertRegex(text, r"""input\b["']?\s*[:=,]""")
                self.assertNotRegex(text, r"""["']async["']|\basync: true""")

    def test_clients_that_wait_for_the_server_close_its_input(self) -> None:
        self.assertIn("process.StandardInput.Close();", snippet("csharp/mcp_custom_client.md"))
        self.assertIn("stdin.Close()", snippet("go/mcp/mcp_custom_client.md"))
        self.assertIn("drop(stdin);", snippet("rust/mcp/mcp_custom_client.md"))


def interface_fields(name: str) -> set[str]:
    declarations = read("crates/xberg-node/index.d.ts")
    body = declarations.split(f"export interface {name} {{")[1].split("\n}")[0]
    return set(re.findall(r"^  readonly (\w+)\??:", body, re.MULTILINE))


class TypeScriptTokenReductionSamples(unittest.TestCase):
    def test_options_use_declared_fields_on_a_typed_config(self) -> None:
        declared = interface_fields("TokenReductionOptions")
        self.assertIn("mode", declared)
        declarations = read("crates/xberg-node/index.d.ts")
        reduction_levels = declarations.split("export declare enum ReductionLevel {")[1].split("\n}")[0]
        self.assertRegex(reduction_levels, r'(?m)^  Moderate = "moderate",?$')
        for path in ("typescript/config/token_reduction_config.md", "typescript/utils/token_reduction_example.md"):
            with self.subTest(path=path):
                text = snippet(path)
                options = text.split("tokenReduction: {")[1].split("}")[0]
                self.assertLessEqual(set(re.findall(r"^\s*(\w+):", options, re.MULTILINE)), declared)
                sdk_imports = re.findall(r'import\s*\{([^}]*)\}\s*from "@xberg-io/xberg"', text)
                self.assertIn("ReductionLevel", {name.strip() for group in sdk_imports for name in group.split(",")})
                self.assertRegex(options, r"(?m)^\s*mode:\s*ReductionLevel\.Moderate\s*,?\s*$")
                self.assertIn("const config: ExtractionConfig =", text)


class FeaturesPageClaims(unittest.TestCase):
    FEATURES = "docs-site/src/content/docs/features.mdx"

    def paragraph(self, start: str) -> str:
        return next(line for line in read(self.FEATURES).splitlines() if line.startswith(start))

    def test_page_rendering_is_described_as_rust_only(self) -> None:
        excluded = '"render_pdf_page_to_png",'
        self.assertIn(excluded, read("alef.toml"))
        for stub in ("packages/python/xberg/_xberg.pyi", "crates/xberg-node/index.d.ts"):
            self.assertNotRegex(read(stub), r"(def|function) render_?[Pp]df_?[Pp]age")
        line = self.paragraph("**PDF Page Rendering**")
        self.assertIn("Rust core crate only", line)
        self.assertNotIn("all language bindings", line)
        self.assertNotIn("iterator", line)


class ValidatorOrderClaims(unittest.TestCase):
    CONCEPTS = "docs-site/src/content/docs/concepts/"

    def assert_order(self, text: str, *needles: str) -> None:
        positions = [text.index(needle) for needle in needles]
        self.assertEqual(positions, sorted(positions), needles)

    def test_the_pipeline_validates_after_post_processors_and_before_chunking(self) -> None:
        pipeline = read("crates/xberg/src/core/pipeline/mod.rs")
        self.assert_order(
            pipeline.split("async fn run_pipeline_impl")[-1],
            "ProcessingStage::Late,",
            "execute_token_reduction(result",
            "execute_validators(&result",
            "extract_structured(&result.content",
            "features::execute_final_chunking(",
        )

    def test_concept_pages_give_that_order(self) -> None:
        pipeline = read(self.CONCEPTS + "extraction-pipeline.md")
        self.assert_order(pipeline, 'S6["<b>6. Post-Processors', "Validators</b>", "Chunking</b>")
        self.assert_order(pipeline, "## 6. Post-Processors", "Validators\n\n", "## 8. Structured Extraction + Chunking")
        self.assertNotIn("Validators are the first", pipeline)
        plugins = read(self.CONCEPTS + "plugin-system.md")
        self.assertNotIn("Validators run before post-processors", plugins)
        self.assertIn("Validators run after all post-processors", plugins)

    def test_features_page_gives_that_order(self) -> None:
        features = read("docs-site/src/content/docs/features.mdx")
        self.assert_order(features, "D[Post-Processor Plugin]", "E[Validator Plugin]")
        self.assertNotIn("Validators, quality processing, chunking", features)


class ConceptPageNames(unittest.TestCase):
    CONCEPTS = "docs-site/src/content/docs/concepts/"

    def test_config_and_chunk_fields_are_the_real_ones(self) -> None:
        types = read("crates/xberg/src/types/extraction.rs")
        for field in ("pub content: String,", "pub byte_start: usize,", "pub byte_end: usize,"):
            self.assertIn(field, types)
        page = read(self.CONCEPTS + "extraction-pipeline.md")
        self.assertIn("`use_cache=True`", page)
        self.assertIn("use_cache: false,", read("crates/xberg/src/core/config/extraction/core.rs"))
        self.assertIn("it is off by default", page)
        self.assertIn(".content, .metadata.byte_start, .metadata.byte_end", page)
        for wrong in ("`cache=True`", "start_offset", "Processing history"):
            self.assertNotIn(wrong, page)

    def test_plugin_lifecycle_and_renderer_registration(self) -> None:
        self.assertIn("if `initialize()` fails", read("crates/xberg/src/plugins/registry/validator.rs"))
        page = read(self.CONCEPTS + "plugin-system.md")
        self.assertIn("`initialize()` runs during registration", page)
        self.assertNotIn("lazily", page)
        self.assertIn("register_renderer(Arc::new(MyCustomRenderer))?;", page)
        self.assertNotIn(".write().unwrap()", page)


class UnstructuredMigrationClaims(unittest.TestCase):
    def test_only_real_routes_and_the_real_body_limit(self) -> None:
        router = read("crates/xberg/src/api/router.rs")
        routes = set(re.findall(r'\.route\(\s*"([^"]+)"', router))
        self.assertIn("/v2/extract", routes)
        server = read("crates/xberg/src/core/server_config/mod.rs")
        self.assertIn("const DEFAULT_MAX_REQUEST_BODY_BYTES: usize = 104_857_600;", server)
        page = read("docs-site/src/content/docs/migration/from-unstructured.md")
        named = set(re.findall(r"`(?:GET|POST) (/[^`]+)`", page)) - {"/general/v0/general"}
        self.assertLessEqual(named, routes)
        self.assertNotIn("`/embed`", page)
        self.assertNotIn("10MB", page)
        self.assertIn("up to 100 MB total", page)


class TokenReductionStatistics(unittest.TestCase):
    SAMPLES = ("java/advanced/token_reduction_example.md", "ruby/advanced/token_reduction_example.md")

    def test_samples_do_not_read_metadata_keys_nothing_writes(self) -> None:
        sources = "".join(path.read_text(encoding="utf-8") for path in (ROOT / "crates/xberg/src").rglob("*.rs"))
        for key in ('"original_token_count"', '"token_reduction_ratio"'):
            self.assertNotIn(key, sources)
        for path in self.SAMPLES:
            with self.subTest(path=path):
                text = snippet(path)
                for wrong in ("original_token_count", "token_reduction_ratio", "metadata"):
                    self.assertNotIn(wrong, text)
                self.assertIn("Full content length: ", text)
                self.assertIn("Reduced content length: ", text)


class PdfHierarchySamples(unittest.TestCase):
    def test_every_hierarchy_key_is_a_config_field(self) -> None:
        config = read("crates/xberg/src/core/config/pdf.rs")
        body = config.split("pub struct HierarchyConfig {")[1].split("\n}")[0]
        fields = set(re.findall(r"^    pub (\w+):", body, re.MULTILINE))
        self.assertIn("k_clusters", fields)
        for path, opening in (
            ("ruby/config/pdf_hierarchy_config.md", r"HierarchyConfig\.new\(|hierarchy: \{"),
            ("typescript/config/pdf_hierarchy_config.md", r"hierarchy: \{"),
        ):
            blocks = re.split(opening, snippet(path))[1:]
            self.assertTrue(blocks, path)
            for block in blocks:
                with self.subTest(path=path):
                    keys = re.findall(r"^\s*(\w+):", re.split(r"[)}]", block)[0], re.MULTILINE)
                    snake = {re.sub(r"[A-Z]", lambda m: "_" + m[0].lower(), key) for key in keys}
                    self.assertEqual(snake, fields)


class TypeScriptEmbeddingSample(unittest.TestCase):
    def test_the_hosted_model_has_the_declared_shape(self) -> None:
        declared = 'type: "llm"; llm: LlmConfig'
        self.assertIn(declared, read("crates/xberg-node/index.d.ts"))
        guide = read("docs-site/src/content/docs/guides/llm-integration.mdx")
        sample = guide.split("const config: EmbeddingConfig = {")[1].split("```")[0]
        self.assertIn("type: 'llm',", sample)
        self.assertIn("llm: { model: 'openai/text-embedding-3-small' },", sample)
        self.assertNotIn("modelType", sample)


class QualityAndReductionClaims(unittest.TestCase):
    DOCS = "docs-site/src/content/docs/"

    def test_quality_processing_is_described_as_scoring_only(self) -> None:
        processor = read("crates/xberg/src/text/quality_processor.rs").split("impl PostProcessor")[1]
        body = processor.split("fn processing_stage")[0]
        self.assertIn("result.quality_score = Some(", body)
        self.assertNotIn("result.content =", body)
        features = read(self.DOCS + "features.mdx")
        for wrong in ("NFKC", "mojibake", "TF-IDF", "Three modes"):
            self.assertNotIn(wrong, features)
        self.assertIn("It does not change the text.", features)
        configuration = read(self.DOCS + "guides/configuration.mdx")
        self.assertNotIn("cleans up the extracted text", configuration)
        for page in ("concepts/extraction-pipeline.md", "concepts/plugin-system.md"):
            self.assertNotIn("normalize whitespace", read(self.DOCS + page))

    def test_the_guide_describes_the_lower_levels_as_implemented(self) -> None:
        guide = read(self.DOCS + "guides/token-reduction.mdx")
        rows = dict(re.findall(r"^\| `(\w+)`\s+\| (.*?)\s*\|$", guide, re.MULTILINE))
        self.assertEqual(rows["light"], "Tidy punctuation and whitespace and remove HTML comments.")
        self.assertEqual(rows["moderate"], "Also remove stopwords.")
        self.assertEqual(rows["aggressive"], "Also remove more common words and low-scoring sentences.")

    def test_every_reduction_level_is_listed(self) -> None:
        types = read("crates/xberg/src/core/config/extraction/types.rs")
        levels = re.findall(r"^    (\w+) = \d,", types.split("pub enum ReductionLevel {")[1].split("\n}")[0], re.M)
        self.assertEqual(len(levels), 5)
        line = next(l for l in read(self.DOCS + "features.mdx").splitlines() if l.startswith("**Token Reduction**"))
        for level in levels:
            self.assertIn(f"`{level.lower()}`", line)
        self.assertIn("enable_semantic_clustering: false", read("crates/xberg/src/text/token_reduction/config.rs"))


if __name__ == "__main__":
    unittest.main()
