import importlib.util
import tempfile
import unittest
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path

SCRIPT = Path(__file__).with_name("check_skill_denylist.py")
SPEC = importlib.util.spec_from_file_location("check_skill_denylist", SCRIPT)
assert SPEC and SPEC.loader
denylist = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(denylist)


class CheckSkillDenylistTest(unittest.TestCase):
    def run_on(self, files: dict[str, str]) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name, text in files.items():
                path = root / "plugin/.ai-rulez" / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
            output = StringIO()
            with redirect_stdout(output):
                code = denylist.main(root)
            return code, output.getvalue()

    def test_reports_path_line_and_token(self) -> None:
        code, output = self.run_on({"skills/a/SKILL.md": "# A\n\nExtractionConfig(force_ocr=True)\n"})

        assert code == 1
        assert output == "plugin/.ai-rulez/skills/a/SKILL.md:3: force_ocr\n1 removed name(s) in 1 skill source files\n"

    def test_reports_every_denied_name(self) -> None:
        names = [
            "force_ocr_pages",
            "force_ocr",
            "disable_ocr",
            "ocr_strategy",
            "forceOcr",
            "disableOcr",
            "paddle_ocr_config",
            "max_characters",
            "maxCharacters",
            'xberg = { version = "1',
        ]

        code, output = self.run_on({"a.md": "\n".join(names)})

        assert code == 1
        assert output.splitlines()[:-1] == [
            f"plugin/.ai-rulez/a.md:{line}: {name}" for line, name in enumerate(names, start=1)
        ]

    def test_passes_marked_lines_cli_flags_and_the_environment_variable(self) -> None:
        text = "`force_ocr` became `ocr_mode`. <!-- migration -->\n--force-ocr --disable-ocr XBERG_DISABLE_OCR\n"

        assert self.run_on({"a.md": text}) == (0, "no removed names in 1 skill source files\n")

    def test_fails_when_nothing_was_scanned(self) -> None:
        assert self.run_on({}) == (1, "no files found under plugin/.ai-rulez\n")


if __name__ == "__main__":
    unittest.main()
