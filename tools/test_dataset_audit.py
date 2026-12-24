import json
import tempfile
import unittest
from pathlib import Path

from dataset_audit import create_audit, load_registry, sha256_file


class DatasetAuditTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.registry_path = self.root / "datasets.json"
        self.registry_path.write_text(json.dumps({"datasets": [{
            "id": "sample", "category": "deep_sky_fits_subframes",
            "source": "https://example.invalid/data", "license_note": "CC BY 4.0"
        }]}), encoding="utf-8")
        self.registry = load_registry(self.registry_path)

    def tearDown(self):
        self.temp.cleanup()

    def test_records_sha256_size_and_provenance(self):
        p = self.root / "frame.fits"
        p.write_bytes(b"FITS test payload")
        report = create_audit(self.registry, "sample", [p], "StarStack R27", {"method": "mean"})
        self.assertEqual(report["input_file_count"], 1)
        self.assertEqual(report["files"][0]["sha256"], sha256_file(p))
        self.assertEqual(report["files"][0]["size_bytes"], len(b"FITS test payload"))
        self.assertEqual(report["dataset"]["license_note"], "CC BY 4.0")
        self.assertEqual(report["settings"]["method"], "mean")

    def test_rejects_unknown_dataset(self):
        p = self.root / "frame.fits"
        p.write_bytes(b"x")
        with self.assertRaises(ValueError):
            create_audit(self.registry, "missing", [p], "StarStack")

    def test_rejects_missing_file_and_unsupported_extension(self):
        with self.assertRaises(ValueError):
            create_audit(self.registry, "sample", [self.root / "missing.fits"], "StarStack")
        p = self.root / "notes.txt"
        p.write_text("not an image", encoding="utf-8")
        with self.assertRaises(ValueError):
            create_audit(self.registry, "sample", [p], "StarStack")

    def test_requires_at_least_one_file(self):
        with self.assertRaises(ValueError):
            create_audit(self.registry, "sample", [], "StarStack")


if __name__ == "__main__":
    unittest.main()
