"""R51 DP Global Optimal Horizon Seam & Guided Filter prototype.

Mirrors the exact Rust implementation in `rust/src/skymask.rs` so we can
verify edge behavior (overhanging branches, bright village lights, dim left
glow, Milky Way core touching ridge, right-edge foliage) offline in Python.
"""
from __future__ import annotations

import numpy as np


def dp_ridge_curve(
    lum: np.ndarray,
    med_h: float,
    step_x: int = 4,
    step_y: int = 2,
    smooth_lambda: float = 0.22,
    quad_lambda: float = 0.04,
) -> np.ndarray:
    """Compute a globally optimal continuous ridge curve y[x] from luminance [H, W] in 0..255."""
    h, w = lum.shape
    if h < 16 or w < 16:
        return np.full(w, med_h, dtype=np.float32)

    sky_y0 = int(np.clip(med_h - 0.25 * h, 0, h - 1))
    sky_y1 = int(np.clip(med_h - 0.10 * h, sky_y0, h - 1))
    gnd_y0 = int(np.clip(med_h + 0.08 * h, 0, h - 1))
    gnd_y1 = int(np.clip(med_h + 0.28 * h, gnd_y0, h - 1))

    gnd_patch = lum[gnd_y0 : gnd_y1 + 1 : max(1, h // 160), :: max(1, w // 128)]
    sky_strip = lum[sky_y0 : sky_y1 + 1 : max(1, h // 160), :]
    if gnd_patch.size == 0 or sky_strip.size == 0:
        return np.full(w, med_h, dtype=np.float32)

    col_sky = np.median(sky_strip, axis=0).astype(np.float32)
    sky_med = float(np.median(col_sky))
    gnd_p25 = float(np.percentile(gnd_patch, 25))
    contrast = sky_med - gnd_p25
    if contrast < 8.0:
        return np.full(w, med_h, dtype=np.float32)

    # Smooth per-column local sky capped to avoid bright Milky Way core lifting thr
    hw = max(12, w // 18)
    kernel = np.ones(2 * hw + 1, dtype=np.float32) / float(2 * hw + 1)
    pad = np.pad(col_sky, hw, mode="edge")
    local_sky = np.convolve(pad, kernel, mode="valid")
    local_sky = np.clip(local_sky, gnd_p25 + 0.45 * contrast, sky_med * 1.15)

    # Downsampled cost grid over [y_start, y_end]
    y_start = int(np.clip(med_h - 0.14 * h, 0, h - 1))
    y_end = int(np.clip(med_h + 0.14 * h, y_start, h - 1))
    xs = np.arange(0, w, step_x, dtype=np.int32)
    ys = np.arange(y_start, y_end + 1, step_y, dtype=np.int32)
    if xs[-1] != w - 1:
        xs = np.append(xs, w - 1)
    if len(ys) < 3:
        return np.full(w, med_h, dtype=np.float32)

    gw = len(xs)
    gh = len(ys)
    sub = lum[np.ix_(ys, xs)].astype(np.float32)

    # Vertical box averages above (sky side) and below (ground side)
    band = max(2, int(round(0.015 * h / step_y)))
    csum = np.vstack([np.zeros((1, gw), dtype=np.float32), np.cumsum(sub, axis=0)])
    r_idx = np.arange(gh)
    a0 = np.clip(r_idx - band, 0, gh)
    a1 = r_idx
    b0 = np.clip(r_idx + 1, 0, gh)
    b1 = np.clip(r_idx + 1 + band, 0, gh)
    above_mean = (csum[a1] - csum[a0]) / np.maximum(1, (a1 - a0)[:, None])
    below_mean = (csum[b1] - csum[b0]) / np.maximum(1, (b1 - b0)[:, None])

    local_c = np.maximum(8.0, local_sky[xs] - gnd_p25)[None, :]
    # 1) Gradient reward: bright above, dark below
    grad_score = np.clip((above_mean - below_mean) / local_c, -0.5, 1.5)
    # 2) Regional contrast score: sky above should be brighter than thr, ground below darker
    thr = gnd_p25 + 0.30 * (local_sky[xs] - gnd_p25)[None, :]
    above_ok = np.clip((above_mean - thr) / local_c, -1.0, 1.0)
    below_ok = np.clip((thr - below_mean) / local_c, -1.0, 1.0)
    # Lower cost is better
    cost = 1.5 - 1.15 * grad_score - 0.55 * above_ok - 0.65 * below_ok
    # Gentle edge bias away from top/bottom search borders unless gradient is strong
    cost[0, :] += 0.35
    cost[-1, :] += 0.35

    # Forward DP with bounded vertical jump window
    max_step = max(3, int(round(0.008 * h / step_y)))
    dp = np.empty((gh, gw), dtype=np.float32)
    back = np.zeros((gh, gw), dtype=np.int32)
    dp[:, 0] = cost[:, 0]
    for x in range(1, gw):
        prev = dp[:, x - 1]
        for r in range(gh):
            lo = max(0, r - max_step)
            hi = min(gh, r + max_step + 1)
            dy = np.abs(np.arange(lo, hi, dtype=np.float32) - r)
            cand = prev[lo:hi] + smooth_lambda * dy + quad_lambda * (dy * dy)
            best_off = int(np.argmin(cand))
            dp[r, x] = cost[r, x] + cand[best_off]
            back[r, x] = lo + best_off

    # Backtrace globally optimal continuous path
    path = np.empty(gw, dtype=np.float32)
    cur = int(np.argmin(dp[:, gw - 1]))
    path[gw - 1] = ys[cur]
    for x in range(gw - 2, -1, -1):
        cur = int(back[cur, x + 1])
        path[x] = ys[cur]

    # Interpolate smoothly to full width [0..w-1]
    return np.interp(np.arange(w, dtype=np.float32), xs.astype(np.float32), path).astype(np.float32)


def _box_mean(img: np.ndarray, r: int) -> np.ndarray:
    """Fast separable box mean using edge replication."""
    h, w = img.shape
    if r <= 0:
        return img.copy()
    k = 2 * r + 1
    p = np.pad(img, ((0, 0), (r, r)), mode="edge")
    cs = np.concatenate([np.zeros((h, 1), dtype=np.float32), np.cumsum(p, axis=1)], axis=1)
    tmp = (cs[:, k:] - cs[:, :-k]) / float(k)
    p2 = np.pad(tmp, ((r, r), (0, 0)), mode="edge")
    cs2 = np.concatenate([np.zeros((1, w), dtype=np.float32), np.cumsum(p2, axis=0)], axis=0)
    return (cs2[k:, :] - cs2[:-k, :]) / float(k)


def guided_filter_mask(mask: np.ndarray, guide_lum01: np.ndarray, radius: int = 6, eps: float = 0.008) -> np.ndarray:
    """Edge-preserving Guided Filter that snaps mask edges onto the real ridge luminance."""
    m = mask.astype(np.float32)
    g = np.clip(guide_lum01.astype(np.float32), 0.0, 1.0)
    mean_g = _box_mean(g, radius)
    mean_m = _box_mean(m, radius)
    mean_gg = _box_mean(g * g, radius)
    mean_gm = _box_mean(g * m, radius)
    var_g = np.maximum(0.0, mean_gg - mean_g * mean_g)
    cov_gm = mean_gm - mean_g * mean_m
    a = cov_gm / (var_g + eps)
    b = mean_m - a * mean_g
    mean_a = _box_mean(a, radius)
    mean_b = _box_mean(b, radius)
    return np.clip(mean_a * g + mean_b, 0.0, 1.0)
