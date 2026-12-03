from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import tarfile
import tempfile
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).resolve().parents[1] / "scripts/reference_cache_manifest.py"
SPEC = importlib.util.spec_from_file_location("reference_cache_manifest", MODULE_PATH)
assert SPEC is not None and SPEC.loader is not None
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)

OBJECTS = {
    "omnidocbench/ground_truth/a.txt": b"ground truth\n",
    "omnidocbench/pdf/a.pdf": b"page one\n",
    "omnidocbench/pdf/b.pdf": b"page two\n",
}


class ArchiveFixture(unittest.TestCase):
    """Build a small cache whose lock the real archiver consumes."""

    def setUp(self) -> None:
        """Create the cache files and their lock."""
        self._temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self._temporary.cleanup)
        self.root = Path(self._temporary.name)
        self.cache = self.root / "cache"
        self.lock = self.root / "lock.json"
        self.write_cache()
        self.lock.write_text(
            json.dumps(
                {
                    "schema": 1,
                    "objects": {
                        path: {"size": len(payload), "sha256": hashlib.sha256(payload).hexdigest()}
                        for path, payload in OBJECTS.items()
                    },
                }
            ),
            encoding="utf-8",
        )

    def write_cache(self) -> None:
        """Write the locked objects with their canonical bytes."""
        for path, payload in OBJECTS.items():
            target = self.cache / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(payload)

    def build(self, name: str) -> Path:
        """Archive the current cache into `name` and return its path."""
        archive = self.root / name
        MODULE.create_archive(self.lock, self.cache, archive)
        return archive

    def members(self, archive: Path) -> list[tarfile.TarInfo]:
        """Return the archive's members in stored order."""
        with tarfile.open(archive, mode="r:") as opened:
            return opened.getmembers()


class TestCreateArchive(ArchiveFixture):
    """`create-archive` must be reproducible and refuse unsafe caches."""

    def test_rebuild_is_byte_identical_after_rematerialization(self) -> None:
        """A rebuild must not depend on mtimes, modes or creation order."""
        first = self.build("first.tar")

        # Same content, different filesystem metadata and creation order. ~keep
        for path in OBJECTS:
            target = self.cache / path
            target.chmod(0o600)
            os.utime(target, (1_700_000_000, 1_700_000_000))
        (self.cache / "omnidocbench/pdf/b.pdf").unlink()
        (self.cache / "omnidocbench/pdf/b.pdf").write_bytes(OBJECTS["omnidocbench/pdf/b.pdf"])
        os.utime(self.cache / "omnidocbench/pdf/b.pdf", (1_600_000_000, 1_600_000_000))
        second = self.build("second.tar")

        assert first.read_bytes() == second.read_bytes()

    def test_members_are_sorted_and_carry_no_materialization_metadata(self) -> None:
        """Members must be ordered and stripped of filesystem metadata."""
        members = self.members(self.build("archive.tar"))
        names = [member.name for member in members]

        assert names == sorted(names)
        assert ".reference-ocr-cache/omnidocbench/pdf/a.pdf" in names
        directories = {member.name for member in members if member.isdir()}
        assert ".reference-ocr-cache" in directories
        assert ".reference-ocr-cache/omnidocbench/pdf" in directories
        for member in members:
            assert (member.mtime, member.uid, member.gid, member.uname, member.gname) == (0, 0, 0, "", "")
            assert member.mode == (0o755 if member.isdir() else 0o644)

    def test_unlocked_cache_files_are_not_archived(self) -> None:
        """Only objects the lock pins may enter the archive."""
        fragment = self.cache / "omnidocbench/corpus.lock.fragment.json"
        fragment.write_text("{}", encoding="utf-8")

        names = [member.name for member in self.members(self.build("archive.tar"))]

        assert not [name for name in names if name.endswith("corpus.lock.fragment.json")]

    def test_a_locked_object_that_is_not_a_regular_file_fails(self) -> None:
        """A symlinked object must fail instead of archiving its target."""
        target = self.cache / "omnidocbench/pdf/a.pdf"
        target.unlink()
        target.symlink_to(self.cache / "omnidocbench/pdf/b.pdf")

        with self.assertRaisesRegex(ValueError, "missing a regular file"):
            self.build("archive.tar")


if __name__ == "__main__":
    unittest.main()
