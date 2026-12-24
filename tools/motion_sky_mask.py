#!/usr/bin/env python3
"""R39 Temporal Motion Consistency Sky/Foreground Detector (Python Reference).

Physics-based sky/ground separation matching rust/src/linear/motion_mask.rs:
  - Compares per-pixel temporal dispersion in the static-tripod frame (V_static)
    against the sky-aligned frame (V_sky).
  - Normalized score S = (V_static - V_sky) / (V_static + V_sky + eps) in [-1, 1].
    * S > 0 -> sky (stars lock cleanly in sky-aligned coordinates)
    * S < 0 -> foreground (mountain, trees, lights stay locked on the static tripod)
  - Completely immune to Milky Way brightness, dark clouds, heavy light pollution
    gradients, and exposure/ISO differences.
  - Smoothly falls back to an optional geometric prior mask in zero-texture areas
    where both dispersions stay near the noise floor.
"""
from __future__ import annotations

from typing import Iterable

import cv2
import numpy as np


def _to_luma_cube(frames: Iterable[np.ndarray]) -> np.ndarray:
    arr = np.stack([np.asarray(f, dtype=np.float32) for f in frames], axis=0)
    if arr.ndim == 4 and arr.shape[-1] == 3:
        lum = 0.299 * arr[..., 0] + 0.587 * arr[..., 1] + 0.114 * arr[..., 2]
    elif arr.ndim == 3:
        lum = arr
    else:
        raise ValueError(f"expected (N,H,W) or (N,H,W,3) frames, got {arr.shape}")
    return lum


def _robust_temporal_dispersion(cube: np.ndarray) -> np.ndarray:
    """Compute per-pixel robust temporal dispersion (1.4826 * MAD) over axis 0."""
    with np.errstate(all="ignore"):
        med = np.nanmedian(cube, axis=0)
        mad = np.nanmedian(np.abs(cube - med), axis=0)
    return np.nan_to_num(1.4826 * mad, nan=0.0, posinf=0.0, neginf=0.0).astype(np.float32)


def compute_motion_sky_mask(
    static_frames: Iterable[np.ndarray],
    sky_aligned_frames: Iterable[np.ndarray],
    prior_sky_mask: np.ndarray | None = None,
    noise_floor: float | None = None,
    smooth_sigma: float = 2.0,
    score_gain: float = 5.5,
    spatial_window: int = 11,
) -> dict[str, np.ndarray]:
    """Compute a soft sky probability mask (1.0 = sky, 0.0 = foreground).

    Uses a local spatial box average of (V_static, V_sky) so point stars lend
    strong sky evidence to their immediate dark-sky neighborhood, and stationary
    texture edges lend strong foreground evidence to the surrounding ridge/ground.
    """
    static_lum = _to_luma_cube(static_frames)
    sky_lum = _to_luma_cube(sky_aligned_frames)
    if static_lum.shape != sky_lum.shape:
        raise ValueError("static_frames and sky_aligned_frames must have identical shape")

    v_static_raw = _robust_temporal_dispersion(static_lum)
    v_sky_raw = _robust_temporal_dispersion(sky_lum)

    # Estimate global sensor noise floor from the minimum of the two dispersions (p25)
    min_disp = np.minimum(v_static_raw, v_sky_raw)
    if noise_floor is None:
        nf = max(float(np.percentile(min_disp, 50)) * 1.15, 1e-4)
    else:
        nf = max(float(noise_floor), 1e-4)

    # Spatial aggregation over a small neighborhood bridges spaces between stars
    # without creating a giant halo above the mountain ridge.
    k = max(3, int(spatial_window) | 1)
    v_static = cv2.GaussianBlur(v_static_raw, (k, k), k * 0.35)
    v_sky = cv2.GaussianBlur(v_sky_raw, (k, k), k * 0.35)

    eps = nf * 0.25
    score = np.clip((v_static - v_sky) / (v_static + v_sky + eps), -1.0, 1.0)

    # Smoothstep confidence where motion signal rises meaningfully above noise floor
    peak = np.maximum(v_static, v_sky)
    t = np.clip((peak - nf) / (1.8 * nf), 0.0, 1.0)
    conf = t * t * (3.0 - 2.0 * t)

    p_motion = 1.0 / (1.0 + np.exp(-float(score_gain) * score))
    if prior_sky_mask is None:
        prior = np.full_like(score, 0.5, dtype=np.float32)
    else:
        prior = np.clip(np.asarray(prior_sky_mask, dtype=np.float32), 0.0, 1.0)

    raw_prob = np.clip(conf * p_motion + (1.0 - conf) * prior, 0.0, 1.0)
    if smooth_sigma > 0:
        sk = max(3, int(round(smooth_sigma * 3)) | 1)
        sky_mask = cv2.GaussianBlur(raw_prob, (sk, sk), float(smooth_sigma))
    else:
        sky_mask = raw_prob

    return {
        "sky_mask": np.clip(sky_mask, 0.0, 1.0).astype(np.float32),
        "score": score.astype(np.float32),
        "confidence": conf.astype(np.float32),
        "v_static": v_static.astype(np.float32),
        "v_sky": v_sky.astype(np.float32),
    }
