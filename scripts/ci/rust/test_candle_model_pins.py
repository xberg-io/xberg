"""CI Candle Network downloads each model at the revision that the product ships."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[3]


class CandleModelPinTests(unittest.TestCase):
    def test_every_downloaded_model_is_a_shipped_repository_and_revision(self) -> None:
        stager = (ROOT / "crates" / "xberg" / "src" / "candle_ocr" / "model_stager.rs").read_text()
        shipped = set(re.findall(r'repo: "([^"]+)",\n    revision: "([0-9a-f]{40})",', stager))
        workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "ci-candle-network.yaml").read_text())
        job = workflow["jobs"]["inference"]
        downloaded = {
            (leg["hf_repo"], leg["hf_revision"]) for leg in job["strategy"]["matrix"]["include"] if leg["hf_repo"]
        }
        assert len(downloaded) == 2, downloaded
        assert downloaded <= shipped, downloaded - shipped
        commands = [step["run"] for step in job["steps"] if 'hf" download' in step.get("run", "")]
        assert len(commands) == 1
        assert 'download "$HF_REPO" --revision "$HF_REVISION"' in commands[0]


if __name__ == "__main__":
    unittest.main()
