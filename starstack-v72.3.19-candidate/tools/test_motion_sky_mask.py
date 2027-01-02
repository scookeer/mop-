#!/usr/bin/env python3
"""Unit tests for R39 physics-based temporal motion consistency sky/foreground mask."""
from __future__ import annotations

import sys
import unittest
from pathlib import Path

import cv2
import numpy as np

THIS_DIR = Path(__file__).resolve().parent
if str(THIS_DIR) not in sys.path:
    sys.path.insert(0, str(THIS_DIR))

from motion_sky_mask import compute_motion_sky_mask


def _build_nightscape_sequence(
    seed: int,
    scene: str,
    n_frames: int = 10,
    size: int = 160,
) -> tuple[list[np.ndarray], list[np.ndarray], np.ndarray]:
    rng = np.random.default_rng(seed)
    h = w = size
    yy, xx = np.mgrid[0:h, 0:w].astype(np.float32)
    ridge_y = (h * 0.65 + 10.0 * np.sin(xx * 0.05) + 5.0 * np.cos(xx * 0.12)).astype(np.float32)
    gt_sky = (yy < ridge_y).astype(np.float32)

    sky = np.full((h, w, 3), 0.10, dtype=np.float32)
    if scene == "bright_milky_way":
        # Intense vertical Milky Way core touching the ridge (classic black-fog trigger)
        mw = 0.45 * np.exp(-((xx - w * 0.5) ** 2) / (2 * 18.0 ** 2))
        sky[..., 0] += mw * 0.85
        sky[..., 1] += mw * 0.90
        sky[..., 2] += mw * 1.15
    elif scene == "light_pollution":
        # Horizon brighter than zenith!
        lp = 0.35 * ((yy / h) ** 1.8)
        sky[..., 0] += lp * 1.2
        sky[..., 1] += lp * 0.85
        sky[..., 2] += lp * 0.45
    elif scene == "dark_cloud":
        # Dark cloud band right above the mountain with mountain-like luminance
        cloud = -0.055 * np.exp(-((yy - h * 0.56) ** 2) / (2 * 12.0 ** 2))
        sky += cloud[..., None]
        sky = np.clip(sky, 0.02, 1.0)

    # Sprinkle crisp Gaussian stars across the sky
    for _ in range(180):
        cx = rng.uniform(4, w - 4)
        cy = rng.uniform(4, h * 0.72)
        amp = rng.uniform(0.35, 0.95)
        patch = amp * np.exp(-((xx - cx) ** 2 + (yy - cy) ** 2) / (2 * 1.1 ** 2))
        sky += patch[..., None]
    sky = np.clip(sky, 0.0, 1.0)

    # Foreground texture
    fg = np.full((h, w, 3), 0.035, dtype=np.float32)
    if scene == "low_contrast_haze":
        # Distant hazy mountain only ~12% darker than ambient sky (brightness heuristic fails!)
        fg = np.full((h, w, 3), 0.088, dtype=np.float32)
    # Fine ridge texture / rocks / distant town lights (stationary on tripod)
    tex = 0.045 * np.sin(xx * 0.55) * np.cos(yy * 0.48)
    fg = np.clip(fg + tex[..., None], 0.0, 1.0)
    cv2.circle(fg, (w // 3, int(h * 0.80)), 2, (0.9, 0.8, 0.6), -1)
    cv2.circle(fg, (2 * w // 3, int(h * 0.78)), 2, (0.9, 0.9, 0.7), -1)

    center = (w * 0.5, h * 0.22)
    static_frames: list[np.ndarray] = []
    aligned_frames: list[np.ndarray] = []
    for i in range(n_frames):
        ang = (i - n_frames / 2.0) * 1.8
        M = cv2.getRotationMatrix2D(center, ang, 1.0)
        rot_sky = cv2.warpAffine(sky, M, (w, h), flags=cv2.INTER_LINEAR, borderMode=cv2.BORDER_REFLECT_101)
        frame = gt_sky[..., None] * rot_sky + (1.0 - gt_sky[..., None]) * fg
        frame = np.clip(frame + rng.normal(0.0, 0.010, frame.shape).astype(np.float32), 0.0, 1.0)
        static_frames.append(frame)
        Minv = cv2.getRotationMatrix2D(center, -ang, 1.0)
        aligned_frames.append(cv2.warpAffine(frame, Minv, (w, h), flags=cv2.INTER_LINEAR, borderMode=cv2.BORDER_REFLECT_101))
    return static_frames, aligned_frames, gt_sky


class TestMotionSkyMask(unittest.TestCase):
    def _assert_scene_accuracy(self, scene: str, seed: int, min_acc: float = 0.86) -> None:
        static_f, aligned_f, gt_sky = _build_nightscape_sequence(seed, scene)
        res = compute_motion_sky_mask(static_f, aligned_f, smooth_sigma=1.5, spatial_window=11)
        pred_sky = (res["sky_mask"] >= 0.5).astype(np.float32)
        acc = float(np.mean(pred_sky == gt_sky))
        self.assertGreaterEqual(acc, min_acc, f"{scene} accuracy {acc:.3f} < {min_acc}")

    def test_bright_milky_way_no_black_fog(self) -> None:
        self._assert_scene_accuracy("bright_milky_way", 101, min_acc=0.88)

    def test_low_contrast_hazy_mountain(self) -> None:
        self._assert_scene_accuracy("low_contrast_haze", 202, min_acc=0.86)

    def test_heavy_light_pollution_gradient(self) -> None:
        self._assert_scene_accuracy("light_pollution", 303, min_acc=0.86)

    def test_dark_cloud_above_mountain(self) -> None:
        self._assert_scene_accuracy("dark_cloud", 404, min_acc=0.86)

    def test_zero_texture_falls_back_to_prior(self) -> None:
        flat = [np.full((32, 32, 3), 0.1, dtype=np.float32) for _ in range(5)]
        prior = np.zeros((32, 32), dtype=np.float32)
        prior[:16, :] = 1.0
        res = compute_motion_sky_mask(flat, flat, prior_sky_mask=prior, noise_floor=0.01)
        self.assertGreater(float(np.mean(res["sky_mask"][:12, :])), 0.9)
        self.assertLess(float(np.mean(res["sky_mask"][20:, :])), 0.1)


if __name__ == "__main__":
    unittest.main()
