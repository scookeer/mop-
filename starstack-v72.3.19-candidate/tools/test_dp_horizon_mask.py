"""Unit tests for R51 DP Global Optimal Horizon Seam & Guided Filter."""
from __future__ import annotations

import unittest
import numpy as np

from dp_horizon_mask import dp_ridge_curve, guided_filter_mask


class TestDpHorizonMask(unittest.TestCase):
    def _make_scene(self, h: int = 300, w: int = 400):
        """Nightscape with dim left glow, bright MW center, overhanging left branch, and white town light."""
        y, x = np.mgrid[0:h, 0:w].astype(np.float32)
        # Real curved mountain ridge spanning edge-to-edge
        true_ridge = 215.0 - 12.0 * np.sin(np.pi * x / w) + 4.0 * np.cos(3.0 * np.pi * x / w)
        # Sky brightness: dim on left (42), bright MW core in middle (95), medium right (68)
        sky_base = 42.0 + 26.0 * (x / w) + 45.0 * np.exp(-((x - w * 0.48) ** 2) / (2.0 * 32.0 ** 2))
        lum = np.where(y < true_ridge, sky_base, 12.0).astype(np.float32)
        # Left overhanging dark tree clump (above real ridge, x=0..22)
        lum[150:198, 0:22] = 10.0
        # Bright village white light cluster at bottom of mountain (x=280..292)
        lum[268:276, 280:292] = 240.0
        # Right edge tiny dark twigs
        lum[188:208, w - 14 : w] = 11.0
        return lum, true_ridge

    def test_dp_tracks_ridge_without_branch_or_light_artifacts(self):
        lum, true_ridge = self._make_scene()
        est = dp_ridge_curve(lum, med_h=205.0, step_x=4, step_y=2)
        err = np.abs(est - true_ridge[0])
        # Median error across entire width must be tiny
        self.assertLess(float(np.median(err)), 5.0)
        # Must NOT spike up to overhanging left tree clump (y=150)
        self.assertGreater(float(est[5]), 185.0)
        # Must NOT dive down to bright village white light (y=268)
        self.assertLess(float(est[286]), 225.0)
        # Must remain continuous edge-to-edge (no giant vertical jumps)
        self.assertLess(float(np.max(np.abs(np.diff(est)))), 4.0)

    def test_guided_filter_sharpens_without_nan(self):
        lum, true_ridge = self._make_scene()
        y, _ = np.mgrid[0:300, 0:400].astype(np.float32)
        coarse = np.clip((true_ridge + 10.0 - y) / 20.0, 0.0, 1.0)
        out = guided_filter_mask(coarse, lum / 255.0, radius=6, eps=0.008)
        self.assertEqual(out.shape, coarse.shape)
        self.assertTrue(np.isfinite(out).all())
        self.assertGreaterEqual(float(out.min()), 0.0)
        self.assertLessEqual(float(out.max()), 1.0)
        # Sky far above ridge stays ~1, ground far below stays ~0
        self.assertGreater(float(out[60, 200]), 0.98)
        self.assertLess(float(out[260, 200]), 0.02)


if __name__ == "__main__":
    unittest.main()
