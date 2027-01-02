#!/usr/bin/env python3
"""R34 4-domain multi-format cross-tool validation benchmark for StarStack.

Generates deterministic, physically realistic linear RAW-like (float32) and
nonlinear sRGB JPG (8-bit, gamma 2.2) test sequences across four domains:
  1. deep_sky    (nebula + Gaussian stars + Poisson/read noise + satellite + chromatic hot pixels)
  2. nightscape  (rotating sky + static mountain silhouette + light pollution gradient)
  3. meteor      (rotating sky + single-frame bright diagonal meteor streak)
  4. star_trails (rotating stars around celestial pole + simulated exposure gaps)

Compares StarStack v67.4.33 baseline algorithms against upgraded R34 / mainstream
reference algorithms aligned with PixInsight, Siril, Sequator, and StarFans.
"""
from __future__ import annotations

import json
import math
import sys
from pathlib import Path
from typing import Any

import cv2
import numpy as np
from PIL import Image

# Ensure local tools/ import works when invoked from repository root
THIS_DIR = Path(__file__).resolve().parent
if str(THIS_DIR) not in sys.path:
    sys.path.insert(0, str(THIS_DIR))

from reference_stack import (
    freeze_ground_stack,
    mean_sigma_clip_lum,
    meteor_extract_composite,
    percentile_clip,
    stack_frames,
    star_trails_gap_fill,
    winsorized_sigma_clip,
)


def linear_to_srgb_jpg_roundtrip(img: np.ndarray, quality: int = 92) -> np.ndarray:
    """Simulate a camera-rendered 8-bit sRGB JPEG roundtrip (then decoded to [0,1])."""
    clipped = np.clip(img, 0.0, 1.0)
    srgb = np.where(clipped <= 0.0031308, clipped * 12.92, 1.055 * (clipped ** (1.0 / 2.4)) - 0.055)
    u8 = np.clip(np.round(srgb * 255.0), 0, 255).astype(np.uint8)
    ok, enc = cv2.imencode(".jpg", cv2.cvtColor(u8, cv2.COLOR_RGB2BGR), [cv2.IMWRITE_JPEG_QUALITY, quality])
    if not ok:
        raise RuntimeError("JPEG encode failed")
    dec = cv2.cvtColor(cv2.imdecode(enc, cv2.IMREAD_COLOR), cv2.COLOR_BGR2RGB).astype(np.float32) / 255.0
    # Linearize back to compare in linear space (shows JPG quantization/gamma loss)
    lin = np.where(dec <= 0.04045, dec / 12.92, ((dec + 0.055) / 1.055) ** 2.4)
    return lin.astype(np.float32)


def _add_stars(canvas: np.ndarray, rng: np.random.Generator, count: int,
               max_y: int | None = None, sigma_range: tuple[float, float] = (0.9, 1.6)) -> None:
    h, w, _ = canvas.shape
    ylim = h if max_y is None else max_y
    yy, xx = np.mgrid[0:h, 0:w]
    for _ in range(count):
        cx = rng.uniform(6, w - 6)
        cy = rng.uniform(6, ylim - 6)
        amp = rng.uniform(0.18, 0.92)
        sig = rng.uniform(*sigma_range)
        tint = np.array([rng.uniform(0.85, 1.15), rng.uniform(0.9, 1.05), rng.uniform(0.85, 1.2)], dtype=np.float32)
        x0, x1 = max(0, int(cx - 5)), min(w, int(cx + 6))
        y0, y1 = max(0, int(cy - 5)), min(h, int(cy + 6))
        patch = np.exp(-((xx[y0:y1, x0:x1] - cx) ** 2 + (yy[y0:y1, x0:x1] - cy) ** 2) / (2.0 * sig * sig))
        canvas[y0:y1, x0:x1] += (amp * patch[..., None]) * tint


def _draw_streak(img: np.ndarray, p0: tuple[int, int], p1: tuple[int, int],
                 color: tuple[float, float, float], thickness: int = 2) -> np.ndarray:
    layer = np.zeros_like(img, dtype=np.float32)
    cv2.line(layer, p0, p1, color, thickness=thickness, lineType=cv2.LINE_AA)
    return cv2.GaussianBlur(layer, (3, 3), 0.7)


def _robust_bg_sigma(img: np.ndarray, mask: np.ndarray) -> float:
    vals = img[mask]
    lum = 0.299 * vals[:, 0] + 0.587 * vals[:, 1] + 0.114 * vals[:, 2]
    med = float(np.median(lum))
    return float(1.4826 * np.median(np.abs(lum - med)))


def run_deep_sky(rng: np.random.Generator, n_frames: int = 12, size: int = 192) -> dict[str, Any]:
    h = w = size
    yy, xx = np.mgrid[0:h, 0:w].astype(np.float32)
    base = np.full((h, w, 3), 0.045, dtype=np.float32)
    # Faint emission nebula + soft gradient
    neb = 0.14 * np.exp(-((xx - w * 0.5) ** 2 / (2 * 28 ** 2) + (yy - h * 0.48) ** 2 / (2 * 20 ** 2)))
    base[..., 0] += neb * 1.15
    base[..., 1] += neb * 0.42
    base[..., 2] += neb * 0.65
    _add_stars(base, rng, count=65)
    base = np.clip(base, 0.0, 1.0)

    # Background mask (excluding nebula core and bright stars)
    bg_mask = (np.max(base, axis=-1) < 0.06)

    # Clean reference satellite & hot pixel masks
    sat_layer = _draw_streak(base, (12, 30), (w - 14, h - 42), (0.85, 0.85, 0.90), thickness=2)
    sat_mask = np.max(sat_layer, axis=-1) > 0.05
    hot_coords = [(40, 40, 0), (140, 55, 1), (88, 150, 2), (160, 130, 0)]  # pure chromatic spikes

    frames_raw: list[np.ndarray] = []
    frames_jpg: list[np.ndarray] = []
    for i in range(n_frames):
        # Poisson-like shot noise + Gaussian read noise
        noisy = base + rng.normal(0.0, 0.014, base.shape).astype(np.float32)
        if i == 3:
            noisy += sat_layer  # bright satellite trail in 1 frame
        if i == 6:
            noisy += _draw_streak(base, (w - 20, 20), (35, h - 25), (0.65, 0.70, 0.80), thickness=1)
        if i == 2:
            for y, x, ch in hot_coords:
                noisy[y, x, ch] += 0.75  # chromatic hot pixel
        frame_raw = np.clip(noisy, 0.0, 1.0).astype(np.float32)
        frames_raw.append(frame_raw)
        frames_jpg.append(linear_to_srgb_jpg_roundtrip(frame_raw, quality=90))

    methods = {
        "mean": stack_frames(frames_raw, "mean"),
        "median": stack_frames(frames_raw, "median"),
        "starstack_v67_mean_lum_clip": mean_sigma_clip_lum(frames_raw, sigma=3.0),
        "pixinsight_siril_winsorized": winsorized_sigma_clip(frames_raw, sigma_low=3.0, sigma_high=2.5),
        "percentile_clip": percentile_clip(frames_raw, low_pct=15.0, high_pct=15.0),
        "winsorized_jpg_input": winsorized_sigma_clip(frames_jpg, sigma_low=3.0, sigma_high=2.5),
    }

    single_sigma = _robust_bg_sigma(frames_raw[0], bg_mask)
    metrics: dict[str, Any] = {"single_frame_bg_sigma": round(single_sigma, 5), "methods": {}}
    for name, out in methods.items():
        bg_sig = _robust_bg_sigma(out, bg_mask)
        sat_res = float(np.mean(np.abs(out[sat_mask] - base[sat_mask])))
        hot_res = float(np.mean([abs(float(out[y, x, ch] - base[y, x, ch])) for y, x, ch in hot_coords]))
        rmse_all = float(np.sqrt(np.mean((out - base) ** 2)))
        metrics["methods"][name] = {
            "bg_sigma": round(bg_sig, 5),
            "snr_gain_vs_single": round(single_sigma / max(bg_sig, 1e-8), 2),
            "satellite_residual_mae": round(sat_res, 5),
            "hot_pixel_residual_mae": round(hot_res, 5),
            "rmse_vs_ground_truth": round(rmse_all, 5),
        }
    return {"metrics": metrics, "images": {"ground_truth": base, "single": frames_raw[3], **methods}}


def run_nightscape(rng: np.random.Generator, n_frames: int = 10, size: int = 192) -> dict[str, Any]:
    h = w = size
    yy, xx = np.mgrid[0:h, 0:w].astype(np.float32)
    # Mountain ridge horizon
    ridge_y = (h * 0.64 + 14.0 * np.sin(xx * 0.045) + 7.0 * np.cos(xx * 0.11)).astype(np.float32)
    sky_mask = (yy < ridge_y).astype(np.float32)
    fg_mask = (yy >= ridge_y).astype(bool)

    sky_base = np.zeros((h, w, 3), dtype=np.float32)
    sky_base[..., 0] = 0.04 + 0.08 * (yy / h)
    sky_base[..., 1] = 0.05 + 0.06 * (yy / h)
    sky_base[..., 2] = 0.09 + 0.04 * (yy / h)
    _add_stars(sky_base, rng, count=85, max_y=int(h * 0.72))

    # Crisp textured static foreground silhouette (rocks + cabin lights)
    fg_base = np.zeros((h, w, 3), dtype=np.float32)
    fg_base[..., 0] = 0.045 + 0.025 * np.sin(xx * 0.25) * np.cos(yy * 0.2)
    fg_base[..., 1] = 0.048 + 0.020 * np.sin(xx * 0.19 + 1.0)
    fg_base[..., 2] = 0.040 + 0.015 * np.cos(yy * 0.3)
    # Fine ridge edge detail
    cv2.rectangle(fg_base, (w // 2 - 8, int(h * 0.76)), (w // 2 + 8, int(h * 0.85)), (0.35, 0.24, 0.12), -1)
    fg_base = np.clip(fg_base, 0.0, 1.0)

    gt = sky_mask[..., None] * sky_base + (1.0 - sky_mask[..., None]) * fg_base

    # Simulate Earth rotation shifting the sky relative to stationary foreground
    static_frames: list[np.ndarray] = []
    sky_aligned_frames: list[np.ndarray] = []
    center = (w * 0.5, h * 0.25)
    for i in range(n_frames):
        angle = (i - n_frames / 2.0) * 1.1  # degrees per frame
        M = cv2.getRotationMatrix2D(center, angle, 1.0)
        rot_sky = cv2.warpAffine(sky_base, M, (w, h), flags=cv2.INTER_LINEAR, borderMode=cv2.BORDER_REFLECT_101)
        frame = sky_mask[..., None] * rot_sky + (1.0 - sky_mask[..., None]) * fg_base
        frame = np.clip(frame + rng.normal(0.0, 0.015, frame.shape).astype(np.float32), 0.0, 1.0)
        static_frames.append(frame)
        # De-rotate frame to align sky (which smears the foreground unless freeze-ground is enabled!)
        Minv = cv2.getRotationMatrix2D(center, -angle, 1.0)
        sky_aligned_frames.append(cv2.warpAffine(frame, Minv, (w, h), flags=cv2.INTER_LINEAR, borderMode=cv2.BORDER_REFLECT_101))

    # Compare naive sky-only stack vs Sequator/StarFans style freeze-ground
    sky_only = winsorized_sigma_clip(sky_aligned_frames, sigma_low=3.0, sigma_high=2.5)
    freeze_fg = freeze_ground_stack(sky_aligned_frames, static_frames, sky_mask, feather_px=2.5)

    # Also test JPG roundtrip freeze-ground
    sky_aligned_jpg = [linear_to_srgb_jpg_roundtrip(f, quality=90) for f in sky_aligned_frames]
    static_jpg = [linear_to_srgb_jpg_roundtrip(f, quality=90) for f in static_frames]
    freeze_fg_jpg = freeze_ground_stack(sky_aligned_jpg, static_jpg, sky_mask, feather_px=2.5)

    methods = {
        "naive_sky_aligned_no_mask": sky_only,
        "sequator_starfans_freeze_ground": freeze_fg,
        "freeze_ground_jpg_input": freeze_fg_jpg,
    }
    metrics: dict[str, Any] = {"methods": {}}
    for name, out in methods.items():
        sky_rmse = float(np.sqrt(np.mean((out[sky_mask > 0.5] - gt[sky_mask > 0.5]) ** 2)))
        fg_rmse = float(np.sqrt(np.mean((out[fg_mask] - gt[fg_mask]) ** 2)))
        # Foreground edge sharpness (Laplacian variance)
        fg_gray = cv2.cvtColor(np.clip(out * 255.0, 0, 255).astype(np.uint8), cv2.COLOR_RGB2GRAY)
        gt_gray = cv2.cvtColor(np.clip(gt * 255.0, 0, 255).astype(np.uint8), cv2.COLOR_RGB2GRAY)
        sharp_out = float(cv2.Laplacian(fg_gray[fg_mask], cv2.CV_64F).var())
        sharp_gt = float(cv2.Laplacian(gt_gray[fg_mask], cv2.CV_64F).var())
        metrics["methods"][name] = {
            "sky_rmse": round(sky_rmse, 5),
            "foreground_rmse": round(fg_rmse, 5),
            "foreground_sharpness_ratio": round(sharp_out / max(sharp_gt, 1e-6), 3),
        }
    return {"metrics": metrics, "images": {"ground_truth": gt, "single": static_frames[0], **methods}}


def run_meteor(rng: np.random.Generator, n_frames: int = 10, size: int = 192) -> dict[str, Any]:
    h = w = size
    base = np.full((h, w, 3), 0.04, dtype=np.float32)
    _add_stars(base, rng, count=70)
    meteor_gt = _draw_streak(base, (26, 30), (156, 148), (0.85, 0.96, 0.65), thickness=2)
    meteor_mask = np.max(meteor_gt, axis=-1) > 0.05
    bg_mask = (np.max(base, axis=-1) < 0.06) & (~meteor_mask)

    frames: list[np.ndarray] = []
    for i in range(n_frames):
        f = base + rng.normal(0.0, 0.014, base.shape).astype(np.float32)
        if i == 4:
            f += meteor_gt
        frames.append(np.clip(f, 0.0, 1.0).astype(np.float32))

    deep_sky_reject = winsorized_sigma_clip(frames, sigma_low=3.0, sigma_high=2.2)
    pure_max = stack_frames(frames, "max")
    composite, meteor_layer = meteor_extract_composite(frames, sigma_thresh=4.5, min_streak_px=12)

    methods = {
        "winsorized_reject_mode": deep_sky_reject,
        "pure_max_naive": pure_max,
        "starfans_meteor_composite": composite,
    }
    metrics: dict[str, Any] = {"methods": {}}
    gt_peak = float(np.max(meteor_gt[meteor_mask]))
    for name, out in methods.items():
        bg_sig = _robust_bg_sigma(out, bg_mask)
        meteor_retention = float(np.mean(np.maximum(out[meteor_mask] - base[meteor_mask], 0.0)) / max(np.mean(meteor_gt[meteor_mask]), 1e-6))
        metrics["methods"][name] = {
            "bg_sigma": round(bg_sig, 5),
            "meteor_flux_retention": round(meteor_retention, 3),
            "rmse_vs_clean_sky": round(float(np.sqrt(np.mean((out - base) ** 2))), 5),
        }
    return {"metrics": metrics, "images": {"ground_truth_meteor": base + meteor_gt, "meteor_layer": meteor_layer, **methods}}


def run_star_trails(rng: np.random.Generator, n_frames: int = 24, size: int = 192) -> dict[str, Any]:
    h = w = size
    stars = np.full((h, w, 3), 0.025, dtype=np.float32)
    _add_stars(stars, rng, count=48)
    pole = (w * 0.5, h * 0.5)

    frames_full: list[np.ndarray] = []
    frames_gapped: list[np.ndarray] = []
    for i in range(n_frames):
        M = cv2.getRotationMatrix2D(pole, i * 1.4, 1.0)
        rot = cv2.warpAffine(stars, M, (w, h), flags=cv2.INTER_LINEAR, borderMode=cv2.BORDER_CONSTANT, borderValue=(0.025, 0.025, 0.025))
        noisy = np.clip(rot + rng.normal(0.0, 0.008, rot.shape).astype(np.float32), 0.0, 1.0)
        frames_full.append(noisy)
        # Simulate brief shutter/cloud drop gaps in frames 7 and 15
        if i in (7, 15):
            gap_frame = np.clip(np.full_like(noisy, 0.025) + rng.normal(0.0, 0.008, noisy.shape).astype(np.float32), 0.0, 1.0)
            frames_gapped.append(gap_frame)
        else:
            frames_gapped.append(noisy)

    gt_full = stack_frames(frames_full, "max")
    pure_max = stack_frames(frames_gapped, "max")
    gap_filled = star_trails_gap_fill(frames_gapped, fade_k=1.0, gap_fill_radius=2, gap_fill_strength=0.90)
    comet_fade = star_trails_gap_fill(frames_gapped, fade_k=0.92, gap_fill_radius=1, gap_fill_strength=0.80)

    trail_mask = np.max(gt_full, axis=-1) > 0.12
    methods = {
        "starstack_v67_pure_max": pure_max,
        "r34_gap_fill_trails": gap_filled,
        "r34_comet_fade_trails": comet_fade,
    }
    metrics: dict[str, Any] = {"methods": {}}
    for name, out in methods.items():
        coverage = float(np.mean(np.max(out[trail_mask], axis=-1) > 0.12))
        rmse_vs_nogap = float(np.sqrt(np.mean((out - gt_full) ** 2)))
        metrics["methods"][name] = {
            "trail_continuity_coverage": round(coverage, 4),
            "rmse_vs_gapless_gt": round(rmse_vs_nogap, 5),
        }
    return {"metrics": metrics, "images": {"gapless_gt": gt_full, **methods}}


def save_comparison_figure(results: dict[str, Any], out_png: Path) -> None:
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt

    def stretch(img: np.ndarray, black: float = 0.02, white: float = 0.35) -> np.ndarray:
        return np.clip((img - black) / max(white - black, 1e-6), 0.0, 1.0)

    rows = [
        ("Deep Sky (RAW-like)", results["deep_sky"]["images"], [
            ("Single (sat+hotpx)", "single", (0.01, 0.35)),
            ("StarStack v67\nMean+LumClip", "starstack_v67_mean_lum_clip", (0.01, 0.35)),
            ("PI/Siril\nWinsorized", "pixinsight_siril_winsorized", (0.01, 0.35)),
            ("Ground Truth", "ground_truth", (0.01, 0.35)),
        ]),
        ("Nightscape (Freeze Ground)", results["nightscape"]["images"], [
            ("Single Frame", "single", (0.0, 0.45)),
            ("Naive Sky-Only\n(Blurred FG)", "naive_sky_aligned_no_mask", (0.0, 0.45)),
            ("Freeze Ground\n(Sequator/StarFans)", "sequator_starfans_freeze_ground", (0.0, 0.45)),
            ("Ground Truth", "ground_truth", (0.0, 0.45)),
        ]),
        ("Meteor (Reject vs Extract)", results["meteor"]["images"], [
            ("Winsorized Reject\n(Deep Sky Mode)", "winsorized_reject_mode", (0.01, 0.35)),
            ("Naive Max\n(Noisy Sky)", "pure_max_naive", (0.01, 0.35)),
            ("Meteor Composite\n(StarFans Mode)", "starfans_meteor_composite", (0.01, 0.35)),
            ("Extracted Layer", "meteor_layer", (0.0, 0.65)),
        ]),
        ("Star Trails (Gap Fill)", results["star_trails"]["images"], [
            ("Gapless GT", "gapless_gt", (0.0, 0.55)),
            ("StarStack v67\nPure Max (Gaps)", "starstack_v67_pure_max", (0.0, 0.55)),
            ("R34 Gap-Fill\nTrails", "r34_gap_fill_trails", (0.0, 0.55)),
            ("R34 Comet Fade\n(k=0.92)", "r34_comet_fade_trails", (0.0, 0.55)),
        ]),
    ]

    fig, axes = plt.subplots(4, 4, figsize=(13, 13), facecolor="#0d1117")
    for r, (row_label, imgs, cols) in enumerate(rows):
        for c, (title, key, (bk, wt)) in enumerate(cols):
            ax = axes[r, c]
            ax.imshow(stretch(imgs[key], bk, wt))
            ax.set_title(title, color="#e6edf3", fontsize=9.5, pad=5)
            ax.set_xticks([])
            ax.set_yticks([])
            for sp in ax.spines.values():
                sp.set_edgecolor("#30363d")
            if c == 0:
                ax.set_ylabel(row_label, color="#58a6ff", fontsize=10, fontweight="bold", labelpad=8)

    fig.suptitle(
        "StarStack R34 4-Domain Validation: Baseline vs PixInsight / Siril / Sequator / StarFans Algorithms",
        color="#f0f6fc", fontsize=12.5, fontweight="bold", y=0.985,
    )
    plt.tight_layout(rect=[0.01, 0.01, 0.99, 0.965])
    out_png.parent.mkdir(parents=True, exist_ok=True)
    fig.savefig(out_png, dpi=140, facecolor="#0d1117")
    plt.close(fig)


def main() -> int:
    rng = np.random.default_rng(20261219)
    res = {
        "deep_sky": run_deep_sky(rng),
        "nightscape": run_nightscape(rng),
        "meteor": run_meteor(rng),
        "star_trails": run_star_trails(rng),
    }
    report = {k: v["metrics"] for k, v in res.items()}
    bench_dir = THIS_DIR.parent / "benchmarks"
    bench_dir.mkdir(parents=True, exist_ok=True)
    out_json = bench_dir / "R34_CROSS_TOOL_BENCHMARK.json"
    out_png = bench_dir / "R34_CROSS_TOOL_BENCHMARK.png"
    out_json.write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")
    save_comparison_figure(res, out_png)
    print(json.dumps(report, indent=2, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
