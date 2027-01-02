import json
import tempfile
import unittest
from pathlib import Path

import numpy as np
from PIL import Image

from starstack_lab import init_workspace, inventory_dataset, analyze_dataset, render_html_report


class StarStackLabTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name) / "lab"

    def tearDown(self):
        self.temp.cleanup()

    def _make_dataset(self):
        init_workspace(self.root, "test-night", "widefield", "https://example.invalid/data", "CC0", "diagnostic-only")
        source = self.root / "datasets" / "test-night" / "source"
        yy, xx = np.mgrid[:256, :256]
        image = np.full((256, 256), 12, dtype=np.float32)
        for x, y, amp in ((40, 50, 180), (100, 120, 220), (190, 80, 160), (70, 210, 200), (220, 220, 150)):
            image += amp * np.exp(-((xx-x)**2 + (yy-y)**2) / (2 * 1.6**2))
        image += np.random.default_rng(4).normal(0, 1.5, image.shape)
        Image.fromarray(np.clip(image, 0, 255).astype(np.uint8)).save(source / "frame-0001.png")
        return self.root / "datasets" / "test-night"

    def test_init_inventory_and_hash_pinned_manifest(self):
        ds = self._make_dataset()
        inv = inventory_dataset(ds)
        self.assertEqual(inv["frame_count"], 1)
        manifest = json.loads((ds / "compare-manifest.json").read_text())
        self.assertEqual(manifest["schema_version"], 2)
        self.assertEqual(len(manifest["source_frames"]), 1)
        self.assertEqual(manifest["outputs"][0]["consumed_source_frame_sha256"], inv["frames"][0]["sha256"] and [inv["frames"][0]["sha256"]])

    def test_analyze_writes_json_csv_and_html(self):
        ds = self._make_dataset()
        inventory_dataset(ds)
        result = analyze_dataset(ds)
        self.assertTrue(Path(result["json"]).is_file())
        self.assertTrue(Path(result["csv"]).is_file())
        report = render_html_report([Path(result["json"])], self.root / "reports" / "index.html", "Lab Test")
        self.assertTrue(report.is_file())
        self.assertIn("Sequence analysis", report.read_text())

    def test_empty_source_is_rejected(self):
        init_workspace(self.root, "empty", "widefield", "", "", "diagnostic-only")
        with self.assertRaises(ValueError):
            inventory_dataset(self.root / "datasets" / "empty")


if __name__ == "__main__":
    unittest.main()
