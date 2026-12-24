#!/usr/bin/env python3
"""Unit tests for R34 mainstream-aligned stacking algorithms in reference_stack.py."""
from __future__ import annotations

import sys
import unittest
from pathlib import Path

import numpy as np

THIS_DIR = Path(__file__).resolve().parent
if str(THIS_DIR) not in sys.path:
    sys.path.insert(0, str(THIS_DIR))

from reference_stack import (
    freeze_ground_stack,
    mean_sigma_clip_lum,
    meteor_extract_composite,
    percentile_clip,
    star_trails_gap_fill,
    winsorized_sigma_clip,
)


class TestR34Algorithms(unittest.TestCase):
    def test_winsorized_rejects_bright_satellite_outlier(self) -> None:
        rng = np.random.default_rng(7)
        frames = [0.05 + rng.normal(0.0, 0.008, (24, 24, 3)).astype(np.float32) for _ in range(10)]
        frames[3][12, :, :] = 0.90  # bright satellite streak
        out = winsorized_sigma_clip(frames, sigma_low=3.0, sigma_high=2.5)
        self.assertLess(float(np.abs(np.mean(out[12, :, :]) - 0.05)), 0.01)

    def test_winsorized_handles_nan_invalid_samples(self) -> None:
        frames = [np.full((12, 12, 3), 0.1, dtype=np.float32) for _ in range(6)]
        frames[0][4, 4, :] = np.nan
        frames[2][4, 4, :] = np.inf
        frames[4][4, 4, :] = 0.95
        out = winsorized_sigma_clip(frames)
        self.assertTrue(np.isfinite(out[4, 4, :]).all())
        self.assertAlmostEqual(float(out[4, 4, 0]), 0.1, places=3)

    def test_percentile_clip_small_stack(self) -> None:
        frames = [np.full((8, 8, 3), 0.20, dtype=np.float32) for _ in range(5)]
        frames[1][2, 2, :] = 0.99
        out = percentile_clip(frames, low_pct=15.0, high_pct=15.0)
        self.assertAlmostEqual(float(out[2, 2, 0]), 0.20, places=3)

    def test_winsorized_beats_mean_lum_on_masking_outlier(self) -> None:
        rng = np.random.default_rng(13)
        frames = [0.05 + rng.normal(0.0, 0.01, (16, 16, 3)).astype(np.float32) for _ in range(8)]
        frames[2][8, 8, :] = 0.85
        base_out = mean_sigma_clip_lum(frames, sigma=3.0)
        win_out = winsorized_sigma_clip(frames, sigma_low=3.0, sigma_high=2.5)
        self.assertLess(float(abs(win_out[8, 8, 0] - 0.05)), float(abs(base_out[8, 8, 0] - 0.05)))

    def test_freeze_ground_preserves_foreground_and_sky(self) -> None:
        h, w = 32, 32
        sky_mask = np.zeros((h, w), dtype=np.float32)
        sky_mask[:16, :] = 1.0
        sky_aligned = [np.full((h, w, 3), 0.10, dtype=np.float32) for _ in range(5)]
        static_fg = [np.full((h, w, 3), 0.40, dtype=np.float32) for _ in range(5)]
        out = freeze_ground_stack(sky_aligned, static_fg, sky_mask, feather_px=1.0)
        self.assertAlmostEqual(float(out[2, 16, 0]), 0.10, places=3)
        self.assertAlmostEqual(float(out[30, 16, 0]), 0.40, places=3)

    def test_meteor_extract_composite_retains_streak(self) -> None:
        rng = np.random.default_rng(42)
        frames = [0.04 + rng.normal(0.0, 0.008, (48, 48, 3)).astype(np.float32) for _ in range(8)]
        for k in range(10, 34):
            frames[3][k, k, :] += 0.70
        comp, layer = meteor_extract_composite(frames, sigma_thresh=4.5, min_streak_px=10)
        self.assertGreater(float(np.mean(layer[12:32, 12:32].diagonal() if False else np.diag(layer[12:32, 12:32, 0]))), 0.35)
        self.assertLess(float(np.abs(np.mean(comp[4:10, 35:45]) - 0.04)), 0.01)

    def test_star_trails_gap_fill_never_darkens_existing(self) -> None:
        frames = [np.zeros((24, 24, 3), dtype=np.float32) for _ in range(5)]
        frames[0][12, 8:10, :] = 0.8
        frames[1][12, 11:13, :] = 0.8  # 1px gap at x=10
        pure_max = np.maximum.reduce(frames)
        filled = star_trails_gap_fill(frames, fade_k=1.0, gap_fill_radius=1, gap_fill_strength=0.9)
        self.assertTrue(np.all(filled >= pure_max - 1e-6))
        self.assertGreater(float(filled[12, 10, 0]), 0.5)


if __name__ == "__main__":
    unittest.main()
