import hashlib
import json
import tempfile
import unittest
from pathlib import Path

import numpy as np
from PIL import Image

from compare_stacks import compare_manifest, load_manifest


class CompareStacksTests(unittest.TestCase):
    def _images(self, root: Path):
        rng = np.random.default_rng(27)
        h, w = 96, 112
        yy, xx = np.mgrid[:h, :w]
        base = 30 + rng.normal(0, 2, (h, w))
        for x, y in [(18, 20), (48, 28), (80, 60), (34, 76), (94, 17), (64, 47)]:
            base += 90 * np.exp(-((xx-x)**2 + (yy-y)**2) / 3.0)
        a = np.clip(base, 0, 255).astype(np.uint8)
        b = np.clip(base * 1.3 + 12, 0, 255).astype(np.uint8)
        Image.fromarray(a).save(root / 'stack_a.png')
        Image.fromarray(b).save(root / 'stack_b.png')

    def _source(self, root: Path):
        p = root / 'source_001.fits'
        p.write_bytes(b'FAKE-FITS-SOURCE-FRAME-001')
        digest = hashlib.sha256(p.read_bytes()).hexdigest()
        return p, digest

    def _manifest(self, root: Path, files=None, schema=1):
        data = {'schema_version': schema, 'source_sequence_id': 'test/sequence-01',
                'source_frame_sha256': ['a' * 64, 'b' * 64],
                'outputs': [{'software': 'StarStack', 'version': 'dev', 'file': 'stack_a.png'},
                            {'software': 'Siril', 'version': 'test', 'file': 'stack_b.png'}]}
        if files: data['outputs'][1]['file'] = files
        if schema == 2:
            source, digest = self._source(root)
            data['source_frames'] = [{'file': source.name, 'sha256': digest}]
            data['source_frame_sha256'] = [digest]
            for output in data['outputs']:
                output['consumed_source_frame_sha256'] = [digest]
        p = root / 'manifest.json'; p.write_text(json.dumps(data), encoding='utf-8'); return p

    def test_compares_same_geometry_and_reports_photometric_fit(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td); self._images(root)
            report = compare_manifest(self._manifest(root))
            self.assertEqual(report['source_frame_count'], 2)
            self.assertEqual(report['output_geometry'], {'width': 112, 'height': 96})
            pair = report['outputs'][1]['comparison_to_reference']
            self.assertAlmostEqual(pair['candidate_from_reference_linear_gain'], 1.3, delta=0.03)
            self.assertIn('gradient_residual_rmse', pair)
            self.assertEqual(report['source_frame_verification']['status'], 'declared_only_unverified')

    def test_schema_v2_verifies_source_file_and_consumed_hashes(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td); self._images(root)
            report = compare_manifest(self._manifest(root, schema=2))
            self.assertEqual(report['source_frame_verification']['status'], 'verified')
            self.assertEqual(report['source_frame_verification']['verified_count'], 1)

    def test_schema_v2_rejects_modified_source_file(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td); self._images(root)
            manifest = self._manifest(root, schema=2)
            (root / 'source_001.fits').write_bytes(b'modified source')
            with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
                compare_manifest(manifest)

    def test_schema_v2_rejects_output_consumed_frame_mismatch(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td); self._images(root)
            manifest = self._manifest(root, schema=2)
            data = json.loads(manifest.read_text())
            data['outputs'][1]['consumed_source_frame_sha256'] = ['c' * 64]
            manifest.write_text(json.dumps(data))
            with self.assertRaisesRegex(ValueError, 'consumed source-frame hashes'):
                load_manifest(manifest)

    def test_rejects_different_dimensions(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td); self._images(root)
            Image.fromarray(np.zeros((80, 90), dtype=np.uint8)).save(root / 'small.png')
            with self.assertRaisesRegex(ValueError, 'geometry mismatch'):
                compare_manifest(self._manifest(root, 'small.png'))

    def test_rejects_invalid_or_duplicate_source_hashes(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            p = self._manifest(root)
            data = json.loads(p.read_text()); data['source_frame_sha256'] = ['x' * 64]
            p.write_text(json.dumps(data))
            with self.assertRaisesRegex(ValueError, 'SHA-256'):
                load_manifest(p)
            data['source_frame_sha256'] = ['a' * 64, 'A' * 64]
            p.write_text(json.dumps(data))
            with self.assertRaisesRegex(ValueError, 'duplicate'):
                load_manifest(p)


if __name__ == '__main__':
    unittest.main()
