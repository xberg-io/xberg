import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path
from types import ModuleType

# ruff: noqa: D101, D102, PT009, RUF001


def _load_module() -> ModuleType:
    script = Path(__file__).parents[1] / "scripts" / "build_language_sidecar.py"
    spec = importlib.util.spec_from_file_location("build_language_sidecar_under_test", script)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


sidecar = _load_module()


class LabelFromConfidencesTests(unittest.TestCase):
    def test_should_return_the_lowercase_code_of_the_most_confident_language(self):
        self.assertEqual(sidecar.label_from_confidences([("DEU", 0.05), ("ENG", 0.95)]), "eng")

    def test_should_accept_a_confidence_exactly_at_the_bar(self):
        self.assertEqual(sidecar.label_from_confidences([("FRA", sidecar.MIN_CONFIDENCE)]), "fra")

    def test_should_return_undetermined_below_the_bar(self):
        self.assertEqual(sidecar.label_from_confidences([("ENG", 0.6), ("DEU", 0.4)]), "und")

    def test_should_return_undetermined_without_candidates(self):
        self.assertEqual(sidecar.label_from_confidences([]), "und")


class LinguaDetectionTests(unittest.TestCase):
    """Runs the real detector; needs the `bench-language-labels` dependency group."""

    @classmethod
    def setUpClass(cls):
        cls.detector = sidecar.build_detector()

    def test_should_label_each_corpus_script_with_its_iso_639_3_code(self):
        cases = {
            "eng": "The committee reviewed the annual budget and approved the new funding for public libraries.",
            "deu": "Der Ausschuss hat den Haushalt geprüft und die neue Förderung für öffentliche Bibliotheken genehmigt.",
            "jpn": "委員会は年間予算を審査し、公共図書館への新しい資金提供を承認しました。",
            "kor": "위원회는 연간 예산을 검토하고 공공 도서관에 대한 새로운 자금 지원을 승인했습니다.",
            "zho": "委员会审查了年度预算，并批准了对公共图书馆的新拨款。",
            "ara": "راجعت اللجنة الميزانية السنوية ووافقت على التمويل الجديد للمكتبات العامة.",
            "heb": "הוועדה בחנה את התקציב השנתי ואישרה את המימון החדש לספריות הציבוריות.",
            "rus": "Комитет рассмотрел годовой бюджет и одобрил новое финансирование публичных библиотек.",
        }
        for expected, text in cases.items():
            with self.subTest(expected=expected):
                self.assertEqual(sidecar.detect_language(self.detector, text), expected)

    def test_should_return_undetermined_for_text_without_language_signal(self):
        for text in ["", "   \n\t", "42 3.14 -- 7/8"]:
            with self.subTest(text=text):
                self.assertEqual(sidecar.detect_language(self.detector, text), "und")

    def test_should_write_sorted_labels_with_detector_provenance(self):
        with tempfile.TemporaryDirectory() as directory:
            gt_dir = Path(directory) / "gt"
            gt_dir.mkdir()
            (gt_dir / "b_doc.txt").write_text(
                "Der Ausschuss hat den Haushalt geprüft und die neue Förderung genehmigt.", encoding="utf-8"
            )
            (gt_dir / "a_doc.txt").write_text("הוועדה בחנה את התקציב השנתי ואישרה את המימון החדש.", encoding="utf-8")
            (gt_dir / "c_doc.md").write_text("Not a text ground truth.", encoding="utf-8")
            out_path = Path(directory) / "languages.json"

            self.assertEqual(sidecar.main([str(gt_dir), "--out", str(out_path)]), 0)

            written = json.loads(out_path.read_text(encoding="utf-8"))
        self.assertEqual(written["schema"], 1)
        self.assertEqual(list(written["languages"].items()), [("a_doc", "heb"), ("b_doc", "deu")])
        provenance = written["provenance"]
        self.assertEqual(provenance["detector"], "lingua-language-detector")
        self.assertRegex(provenance["detector_version"], r"^\d+\.\d+\.\d+$")
        self.assertEqual(provenance["min_confidence"], sidecar.MIN_CONFIDENCE)


if __name__ == "__main__":
    unittest.main()
