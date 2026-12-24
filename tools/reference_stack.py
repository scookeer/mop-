#!/usr/bin/env python3
"""Deterministic reference stack algorithms for StarStack benchmark runs.

This is a benchmark oracle, not a replacement production engine. It operates on
linear grayscale/RGB arrays loaded by astro_benchmark.read_image. Registration
includes translation phase correlation and affine ECC; production
astrophotography registration still needs robust star matching, outlier
rejection, lens-distortion handling and local warps.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
from typing import Iterable

import cv2
import numpy as np


def align_translation(reference: np.ndarray, moving: np.ndarray) -> tuple[np.ndarray, tuple[float, float], float]:
    """Align moving to reference using subpixel phase correlation.

    Returns (aligned, estimated_dx_dy, response). estimated_dx_dy is the shift
    that must be applied to moving in order to align it with reference.
    """
    ref = np.asarray(reference, dtype=np.float32)
    mov = np.asarray(moving, dtype=np.float32)
    if ref.shape != mov.shape or ref.ndim != 2:
        raise ValueError("phase-correlation inputs must be same-size 2-D arrays")
    if not np.isfinite(ref).all() or not np.isfinite(mov).all():
        raise ValueError("phase-correlation inputs must contain only finite values")
    # Remove DC and taper borders to reduce edge discontinuity bias.
    h, w = ref.shape
    window = cv2.createHanningWindow((w, h), cv2.CV_32F)
    a = (ref - float(np.mean(ref))) * window
    b = (mov - float(np.mean(mov))) * window
    (dx, dy), response = cv2.phaseCorrelate(a, b)
    # OpenCV returns the displacement from ref to moving. Reverse it to warp
    # moving back into the reference coordinate system.
    matrix = np.array([[1.0, 0.0, -dx], [0.0, 1.0, -dy]], dtype=np.float32)
    aligned = cv2.warpAffine(mov, matrix, (w, h), flags=cv2.INTER_LINEAR,
                             borderMode=cv2.BORDER_REFLECT)
    return aligned, (-float(dx), -float(dy)), float(response)


def align_translation_masked(
    reference: np.ndarray, moving: np.ndarray, min_overlap: float = 0.20,
) -> tuple[np.ndarray, np.ndarray, tuple[float, float], float]:
    """Mask-aware subpixel translation registration.

    Invalid samples are excluded from shift estimation. The moving image is
    resampled with normalized convolution, and output validity is conservative:
    every bilinear contributor must be valid and the reference pixel must also
    be valid. Returns (aligned, valid_mask, shift_to_reference, response).
    """
    ref = np.asarray(reference, dtype=np.float32)
    mov = np.asarray(moving, dtype=np.float32)
    if ref.shape != mov.shape or ref.ndim != 2 or min(ref.shape) < 16:
        raise ValueError("masked phase-correlation inputs must be same-size 2-D images of at least 16x16")
    if not np.isfinite(min_overlap) or not 0.0 < min_overlap <= 1.0:
        raise ValueError("min_overlap must be in (0, 1]")
    ref_valid = np.isfinite(ref)
    mov_valid = np.isfinite(mov)
    common = ref_valid & mov_valid
    if np.count_nonzero(common) < max(64, int(ref.size * min_overlap)):
        raise ValueError("insufficient finite overlap for masked registration")

    # Fill only for the FFT input; the common mask gates every sample so the
    # fill value cannot be interpreted as actual sky/background structure.
    ref_fill = float(np.median(ref[ref_valid]))
    mov_fill = float(np.median(mov[mov_valid]))
    ref_work = np.where(ref_valid, ref, ref_fill).astype(np.float32)
    mov_work = np.where(mov_valid, mov, mov_fill).astype(np.float32)
    # Inpaint compact invalid islands before correlation. The original validity
    # masks remain authoritative for output; inpainted values are never emitted.
    ref_holes = (~ref_valid).astype(np.uint8)
    mov_holes = (~mov_valid).astype(np.uint8)
    if np.any(ref_holes):
        ref_work = cv2.inpaint(ref_work, ref_holes, 3.0, cv2.INPAINT_TELEA)
    if np.any(mov_holes):
        mov_work = cv2.inpaint(mov_work, mov_holes, 3.0, cv2.INPAINT_TELEA)
    h, w = ref.shape
    window = cv2.createHanningWindow((w, h), cv2.CV_32F)
    # Estimate each frame's DC level from its own valid samples. Invalid holes
    # are median-filled only in the FFT image, avoiding a false hard edge from
    # multiplying two differently positioned validity masks together.
    ref_mean = float(np.mean(ref[ref_valid], dtype=np.float64))
    mov_mean = float(np.mean(mov[mov_valid], dtype=np.float64))
    a = (ref_work - ref_mean) * window
    b = (mov_work - mov_mean) * window
    (dx, dy), response = cv2.phaseCorrelate(a, b)

    shift_x, shift_y = -float(dx), -float(dy)
    matrix = np.array([[1.0, 0.0, shift_x], [0.0, 1.0, shift_y]], dtype=np.float32)
    source_valid = mov_valid.astype(np.float32)
    support = cv2.warpAffine(source_valid, matrix, (w, h), flags=cv2.INTER_LINEAR,
                             borderMode=cv2.BORDER_CONSTANT, borderValue=0.0)
    numerator = cv2.warpAffine(np.where(mov_valid, mov, 0.0).astype(np.float32),
                               matrix, (w, h), flags=cv2.INTER_LINEAR,
                               borderMode=cv2.BORDER_CONSTANT, borderValue=0.0)
    aligned = np.full(ref.shape, np.nan, dtype=np.float32)
    valid_out = ref_valid & (support >= 0.999)
    aligned[valid_out] = numerator[valid_out] / support[valid_out]
    return aligned, valid_out, (shift_x, shift_y), float(response)



def _star_catalog(image: np.ndarray, max_stars: int = 1200, threshold_sigma: float = 5.0,
                  patch_radius: int = 7) -> tuple[np.ndarray, np.ndarray]:
    """Detect isolated stellar peaks and build normalized local-patch descriptors."""
    img = np.asarray(image, dtype=np.float32)
    valid = np.isfinite(img)
    if img.ndim != 2 or min(img.shape) < 32:
        raise ValueError("star-catalog inputs must be 2-D images of at least 32x32")
    values = img[valid]
    if values.size < 128:
        raise ValueError("too few valid pixels for star detection")
    background = float(np.median(values))
    sigma = 1.4826 * float(np.median(np.abs(values - background)))
    if not np.isfinite(sigma) or sigma <= 1e-12:
        sigma = float(np.std(values))
    if not np.isfinite(sigma) or sigma <= 1e-12:
        raise ValueError("star field has no measurable contrast")
    work = np.where(valid, img, background).astype(np.float32)
    # Local maxima are only seeds; centroid/descriptor extraction rejects any
    # patch touching invalid samples, so filled pixels never enter a catalogue.
    dilated = cv2.dilate(work, np.ones((3, 3), np.uint8))
    threshold = background + max(threshold_sigma * sigma, 1e-6)
    ys, xs = np.where(valid & (work >= threshold) & (work >= dilated - sigma * 0.02))
    if len(xs) == 0:
        raise ValueError("no stellar candidates found")
    order = np.argsort(work[ys, xs])[::-1][:max_stars]
    coords: list[tuple[float, float]] = []
    descriptors: list[np.ndarray] = []
    radius = int(patch_radius)
    size = radius * 2 + 1
    for idx in order:
        x, y = int(xs[idx]), int(ys[idx])
        if x < radius + 1 or y < radius + 1 or x >= img.shape[1] - radius - 1 or y >= img.shape[0] - radius - 1:
            continue
        patch_valid = valid[y-radius-1:y+radius+2, x-radius-1:x+radius+2]
        if not patch_valid.all():
            continue
        patch = img[y-radius:y+radius+1, x-radius:x+radius+1].astype(np.float32)
        weights = np.maximum(patch - background, 0.0)
        total = float(weights.sum())
        if total <= 0:
            continue
        yy, xx = np.mgrid[-radius:radius+1, -radius:radius+1]
        cx = float((weights * xx).sum() / total)
        cy = float((weights * yy).sum() / total)
        # A normalized patch descriptor is insensitive to exposure scaling and
        # additive sky level while retaining nearby star-field geometry.
        centered = patch - float(np.median(patch))
        norm = float(np.linalg.norm(centered))
        if norm <= 1e-8:
            continue
        desc = (centered / norm).reshape(-1)
        coords.append((x + cx, y + cy))
        descriptors.append(desc)
    if len(coords) < 6:
        raise ValueError(f"too few usable stars for robust registration ({len(coords)})")
    return np.asarray(coords, np.float32), np.asarray(descriptors, np.float32)



def evaluate_local_distortion_model(
    moving_points: np.ndarray,
    reference_points: np.ndarray,
    global_matrix: np.ndarray,
    image_shape: tuple[int, int],
    *,
    min_points: int = 30,
    min_occupied_cells: int = 8,
    min_improvement: float = 0.15,
    ridge: float = 1e-3,
    seed: int = 2026,
) -> dict:
    """Cross-validate a quadratic local residual model against a global affine fit.

    This is a *model-selection diagnostic only*: it never changes image pixels or
    the production registration transform. A local model is recommended only
    when held-out median residual improves materially and the inlier geometry
    covers enough of the frame. Coordinates are (x, y).
    """
    src = np.asarray(moving_points, dtype=np.float64).reshape(-1, 2)
    dst = np.asarray(reference_points, dtype=np.float64).reshape(-1, 2)
    matrix = np.asarray(global_matrix, dtype=np.float64)
    if src.shape != dst.shape or src.ndim != 2 or src.shape[1] != 2:
        raise ValueError("moving/reference points must be matching Nx2 arrays")
    if matrix.shape != (2, 3) or not np.isfinite(matrix).all():
        raise ValueError("global_matrix must be a finite 2x3 affine matrix")
    h, w = map(int, image_shape)
    if h < 2 or w < 2 or not np.isfinite(src).all() or not np.isfinite(dst).all():
        raise ValueError("invalid image shape or non-finite correspondence")
    if min_points < 12 or min_occupied_cells < 1 or not 0 <= min_improvement < 1 or ridge < 0:
        raise ValueError("invalid local-model validation settings")

    projected = cv2.transform(src.astype(np.float32).reshape(-1, 1, 2), matrix.astype(np.float32)).reshape(-1, 2).astype(np.float64)
    residual = dst - projected
    baseline = np.linalg.norm(residual, axis=1)
    gx = np.clip((dst[:, 0] / w * 4).astype(int), 0, 3)
    gy = np.clip((dst[:, 1] / h * 4).astype(int), 0, 3)
    coverage = len(set(zip(gx.tolist(), gy.tolist())))
    base_result = {
        "method": "quadratic_residual_cv",
        "sample_count": int(len(src)),
        "spatial_coverage_4x4": int(coverage),
        "baseline_heldout_median_px": None,
        "local_heldout_median_px": None,
        "heldout_improvement_fraction": None,
        "recommended": False,
        "reason": None,
    }
    if len(src) < min_points:
        base_result["reason"] = "insufficient_correspondences"
        return base_result
    if coverage < min_occupied_cells:
        base_result["reason"] = "insufficient_spatial_coverage"
        return base_result

    # Normalize coordinates to roughly [-1, 1] for a well-conditioned design.
    x = (src[:, 0] - (w - 1) / 2) / max(w / 2, 1)
    y = (src[:, 1] - (h - 1) / 2) / max(h / 2, 1)
    design = np.column_stack((np.ones(len(src)), x, y, x*x, x*y, y*y))
    rng = np.random.default_rng(seed)
    order = rng.permutation(len(src))
    split = max(8, int(round(len(src) * 0.75)))
    train, test = order[:split], order[split:]
    if len(test) < 6:
        base_result["reason"] = "insufficient_validation_samples"
        return base_result
    gram = design[train].T @ design[train]
    penalty = np.eye(gram.shape[0], dtype=np.float64) * float(ridge)
    penalty[0, 0] = 0.0
    coefficients = np.linalg.solve(gram + penalty, design[train].T @ residual[train])
    corrected = residual[test] - design[test] @ coefficients
    baseline_median = float(np.median(baseline[test]))
    local_median = float(np.median(np.linalg.norm(corrected, axis=1)))
    improvement = ((baseline_median - local_median) / baseline_median) if baseline_median > 1e-9 else 0.0
    base_result.update({
        "baseline_heldout_median_px": baseline_median,
        "local_heldout_median_px": local_median,
        "heldout_improvement_fraction": float(improvement),
        "train_samples": int(len(train)),
        "validation_samples": int(len(test)),
        "recommended": bool(improvement >= min_improvement),
        "reason": "heldout_improvement" if improvement >= min_improvement else "no_material_heldout_improvement",
    })
    return base_result


def align_star_catalog(reference: np.ndarray, moving: np.ndarray, *,
                       max_stars: int = 1200, ratio: float = 0.78,
                       ransac_threshold: float = 2.0,
                       min_matches: int = 6, return_diagnostics: bool = False):
    """Register using star-centroid patch descriptors and a RANSAC similarity transform.

    The returned 2x3 matrix maps moving coordinates into reference coordinates.
    Invalid source samples are propagated through the same resampling footprint;
    invalid reference samples remain invalid. Returns aligned image, valid mask,
    moving-to-reference matrix, and inlier fraction.
    """
    ref = np.asarray(reference, dtype=np.float32)
    mov = np.asarray(moving, dtype=np.float32)
    if ref.shape != mov.shape or ref.ndim != 2 or min(ref.shape) < 32:
        raise ValueError("star-catalog inputs must be same-size 2-D images of at least 32x32")
    if not np.isfinite(ratio) or not 0.5 <= ratio < 1.0:
        raise ValueError("descriptor ratio must be in [0.5, 1)")
    if not np.isfinite(ransac_threshold) or ransac_threshold <= 0:
        raise ValueError("RANSAC threshold must be positive and finite")
    ref_points, ref_desc = _star_catalog(ref, max_stars=max_stars)
    mov_points, mov_desc = _star_catalog(mov, max_stars=max_stars)
    matcher = cv2.BFMatcher(cv2.NORM_L2)
    forward = matcher.knnMatch(mov_desc, ref_desc, k=2)
    reverse = matcher.knnMatch(ref_desc, mov_desc, k=2)
    reverse_best: dict[int, int] = {}
    for pair in reverse:
        if len(pair) == 2 and pair[0].distance < ratio * pair[1].distance:
            reverse_best[pair[0].queryIdx] = pair[0].trainIdx
    good = []
    for pair in forward:
        if len(pair) == 2:
            first, second = pair
            if first.distance < ratio * second.distance and reverse_best.get(first.trainIdx) == first.queryIdx:
                good.append(first)
    if len(good) < min_matches:
        raise ValueError(f"insufficient mutual star-descriptor matches: {len(good)} < {min_matches}")
    src = np.float32([mov_points[m.queryIdx] for m in good]).reshape(-1, 1, 2)
    dst = np.float32([ref_points[m.trainIdx] for m in good]).reshape(-1, 1, 2)
    matrix, inliers = cv2.estimateAffinePartial2D(
        src, dst, method=cv2.RANSAC, ransacReprojThreshold=float(ransac_threshold),
        maxIters=5000, confidence=0.999, refineIters=20
    )
    if matrix is None or inliers is None:
        raise ValueError("RANSAC could not estimate a star-field transform")
    inlier_mask = inliers.reshape(-1).astype(bool)
    inlier_count = int(np.count_nonzero(inlier_mask))
    inlier_fraction = inlier_count / len(good)
    if inlier_count < min_matches or inlier_fraction < 0.25:
        raise ValueError(f"star registration rejected: {inlier_count} inliers from {len(good)} matches")
    h, w = ref.shape
    # Quantify geometric fit on the actual RANSAC inliers, not on image
    # correlation. These are registration diagnostics, not a standalone
    # image-quality score.
    src_xy = src.reshape(-1, 2)
    dst_xy = dst.reshape(-1, 2)
    projected = cv2.transform(src_xy.reshape(-1, 1, 2), matrix).reshape(-1, 2)
    residual = np.linalg.norm(projected - dst_xy, axis=1)
    inlier_residual = residual[inlier_mask]
    inlier_xy = dst_xy[inlier_mask]
    radial = np.sqrt(((inlier_xy[:, 0] - (w - 1) / 2) / max(w / 2, 1)) ** 2 +
                     ((inlier_xy[:, 1] - (h - 1) / 2) / max(h / 2, 1)) ** 2)
    edge_residual = inlier_residual[radial >= 0.70]
    grid_x = np.clip((inlier_xy[:, 0] / max(w, 1) * 4).astype(int), 0, 3)
    grid_y = np.clip((inlier_xy[:, 1] / max(h, 1) * 4).astype(int), 0, 3)
    occupied_cells = len(set(zip(grid_x.tolist(), grid_y.tolist())))
    diagnostics = {
        "candidate_matches": int(len(good)),
        "inlier_matches": inlier_count,
        "inlier_fraction": float(inlier_fraction),
        "reprojection_error_px": {
            "median": float(np.median(inlier_residual)),
            "rms": float(np.sqrt(np.mean(inlier_residual ** 2))),
            "p95": float(np.percentile(inlier_residual, 95)),
            "max": float(np.max(inlier_residual)),
        },
        "edge_inlier_count": int(edge_residual.size),
        "edge_reprojection_error_px": ({
            "median": float(np.median(edge_residual)),
            "p95": float(np.percentile(edge_residual, 95)),
        } if edge_residual.size else None),
        "spatial_coverage": {
            "occupied_cells_4x4": int(occupied_cells),
            "total_cells": 16,
            "fraction": float(occupied_cells / 16.0),
        },
        "local_distortion_model": evaluate_local_distortion_model(
            src_xy[inlier_mask], dst_xy[inlier_mask], matrix, ref.shape
        ),
    }
    mov_valid = np.isfinite(mov)
    ref_valid = np.isfinite(ref)
    support = cv2.warpAffine(mov_valid.astype(np.float32), matrix, (w, h),
                             flags=cv2.INTER_LINEAR, borderMode=cv2.BORDER_CONSTANT, borderValue=0.0)
    numerator = cv2.warpAffine(np.where(mov_valid, mov, 0.0).astype(np.float32),
                               matrix, (w, h), flags=cv2.INTER_LINEAR,
                               borderMode=cv2.BORDER_CONSTANT, borderValue=0.0)
    valid_out = ref_valid & (support >= 0.999)
    aligned = np.full(ref.shape, np.nan, dtype=np.float32)
    aligned[valid_out] = numerator[valid_out] / support[valid_out]
    result = (aligned, valid_out, matrix.astype(np.float32), float(inlier_fraction))
    return (*result, diagnostics) if return_diagnostics else result


def align_affine(reference: np.ndarray, moving: np.ndarray, max_iterations: int = 300,
                 epsilon: float = 1e-7) -> tuple[np.ndarray, np.ndarray, float]:
    """Align a moving frame with an affine ECC warp.

    The returned 2x3 matrix maps reference coordinates into moving-frame
    coordinates; it is therefore applied with WARP_INVERSE_MAP. This handles
    translation, rotation, scale and shear, but not lens distortion or local
    perspective changes. Inputs must be same-size, finite 2-D linear images.
    """
    ref = np.asarray(reference, dtype=np.float32)
    mov = np.asarray(moving, dtype=np.float32)
    if ref.shape != mov.shape or ref.ndim != 2 or min(ref.shape) < 16:
        raise ValueError("affine ECC inputs must be same-size 2-D images of at least 16x16")
    if not np.isfinite(ref).all() or not np.isfinite(mov).all():
        raise ValueError("affine ECC inputs must contain only finite values")
    if max_iterations < 1 or not np.isfinite(epsilon) or epsilon <= 0:
        raise ValueError("invalid affine ECC convergence settings")
    h, w = ref.shape
    # ECC optimizes correlation, not absolute brightness. Mean subtraction and
    # a Hanning window reduce background gradients and border domination.
    window = cv2.createHanningWindow((w, h), cv2.CV_32F)
    template = (ref - float(np.mean(ref))) * window
    input_image = (mov - float(np.mean(mov))) * window
    warp = np.eye(2, 3, dtype=np.float32)
    criteria = (cv2.TERM_CRITERIA_EPS | cv2.TERM_CRITERIA_COUNT,
                int(max_iterations), float(epsilon))
    try:
        correlation, warp = cv2.findTransformECC(
            template, input_image, warp, cv2.MOTION_AFFINE, criteria, None, 5
        )
    except cv2.error as exc:
        raise ValueError(f"affine ECC registration did not converge: {exc}") from exc
    aligned = cv2.warpAffine(
        mov, warp, (w, h),
        flags=cv2.INTER_LINEAR | cv2.WARP_INVERSE_MAP,
        borderMode=cv2.BORDER_REFLECT
    )
    return aligned, warp.copy(), float(correlation)


def stack_frames(frames: Iterable[np.ndarray], method: str = "mean", sigma: float = 3.0) -> np.ndarray:
    """Combine registered linear frames, ignoring per-pixel invalid samples.

    NaN/Inf values represent missing/invalid samples (for example FITS BLANK).
    Pixels with no valid contributors remain NaN. This is a benchmark oracle;
    it does not replace production-engine rejection or weighting policies.
    """
    seq = [np.asarray(f, dtype=np.float32) for f in frames]
    if len(seq) < 2:
        raise ValueError("at least two frames are required")
    shape = seq[0].shape
    if any(f.shape != shape for f in seq):
        raise ValueError("all frames must have identical shapes")
    if method not in ("mean", "median", "max", "sigma_clip"):
        raise ValueError(f"unknown stack method: {method}")
    if method == "sigma_clip" and (not np.isfinite(sigma) or sigma <= 0):
        raise ValueError("sigma must be finite and positive")
    cube = np.stack(seq, axis=0)
    valid = np.isfinite(cube)
    counts = np.sum(valid, axis=0)
    if method == "mean":
        sums = np.sum(np.where(valid, cube, 0.0), axis=0, dtype=np.float64)
        out = sums / np.maximum(counts, 1)
    elif method == "median":
        with np.errstate(all="ignore"):
            out = np.nanmedian(np.where(valid, cube, np.nan), axis=0)
    elif method == "max":
        with np.errstate(all="ignore"):
            out = np.nanmax(np.where(valid, cube, np.nan), axis=0)
    else:
        with np.errstate(all="ignore"):
            med = np.nanmedian(np.where(valid, cube, np.nan), axis=0)
            mad = np.nanmedian(np.abs(cube - med), axis=0)
        robust_sigma = 1.4826 * mad
        # For zero-MAD quantized pixels, retain exact median-valued samples.
        limit = np.maximum(float(sigma) * robust_sigma, 1e-6)
        keep = valid & (np.abs(cube - med) <= limit)
        sums = np.sum(np.where(keep, cube, 0.0), axis=0, dtype=np.float64)
        kept_counts = np.sum(keep, axis=0)
        out = sums / np.maximum(kept_counts, 1)
        counts = kept_counts
    out = np.asarray(out, dtype=np.float32)
    out[counts == 0] = np.nan
    return out




def winsorized_sigma_clip(
    frames: Iterable[np.ndarray],
    sigma_low: float = 3.0,
    sigma_high: float = 2.5,
    max_iters: int = 5,
    winsor_sigma: float = 1.5,
    min_kept: int = 2,
) -> np.ndarray:
    """Iterative Winsorized Sigma Clipping (PixInsight / Siril standard).

    1. Iteratively Huber/Winsor-clamps values outside median +/- winsor_sigma*sigma
       to prevent bright outliers (satellites, meteors, cosmic rays) from inflating
       the dispersion estimate (masking effect).
    2. Rejects samples outside [med - sigma_low * sigma, med + sigma_high * sigma].
    3. Averages remaining valid samples per pixel (falls back to median if < min_kept).
    """
    seq = [np.asarray(f, dtype=np.float32) for f in frames]
    if len(seq) < 2:
        raise ValueError("at least two frames are required")
    cube = np.stack(seq, axis=0)
    valid = np.isfinite(cube)
    with np.errstate(all="ignore"):
        med = np.nanmedian(np.where(valid, cube, np.nan), axis=0)
        mad = np.nanmedian(np.where(valid, np.abs(cube - med), np.nan), axis=0)
    sig = np.maximum(1.4826 * mad, 1e-6)
    work = np.where(valid, cube, np.nan)
    for _ in range(max_iters):
        lo = med - winsor_sigma * sig
        hi = med + winsor_sigma * sig
        clamped = np.where(valid, np.clip(cube, lo, hi), np.nan)
        with np.errstate(all="ignore"):
            new_med = np.nanmedian(clamped, axis=0)
            new_std = np.nanstd(clamped, axis=0) * 1.134
        if not np.any(np.isfinite(new_std)):
            break
        delta = np.nanmax(np.abs(new_std - sig) / np.maximum(sig, 1e-6))
        med = np.where(np.isfinite(new_med), new_med, med)
        sig = np.maximum(np.where(np.isfinite(new_std), new_std, sig), 1e-6)
        if np.isfinite(delta) and delta < 0.005:
            break
    keep = valid & (cube >= med - sigma_low * sig) & (cube <= med + sigma_high * sig)
    kept_counts = np.sum(keep, axis=0)
    sums = np.sum(np.where(keep, cube, 0.0), axis=0, dtype=np.float64)
    out = np.where(kept_counts >= min_kept, sums / np.maximum(kept_counts, 1), med)
    total_valid = np.sum(valid, axis=0)
    out = np.asarray(out, dtype=np.float32)
    out[total_valid == 0] = np.nan
    return out


def mean_sigma_clip_lum(frames: Iterable[np.ndarray], sigma: float = 3.0, min_kept: int = 2) -> np.ndarray:
    """Replicates StarStack v67.4.33 baseline Pass-A mean + Pass-B luminance sigma clip."""
    seq = [np.asarray(f, dtype=np.float32) for f in frames]
    cube = np.stack(seq, axis=0)
    valid = np.isfinite(cube)
    cnt = np.sum(valid, axis=0)
    mean_rgb = np.sum(np.where(valid, cube, 0.0), axis=0, dtype=np.float64) / np.maximum(cnt, 1)
    var = np.sum(np.where(valid, (cube - mean_rgb) ** 2, 0.0), axis=0, dtype=np.float64) / np.maximum(cnt - 1, 1)
    if cube.ndim == 4 and cube.shape[-1] == 3:
        lum_mean = 0.299 * mean_rgb[..., 0] + 0.587 * mean_rgb[..., 1] + 0.114 * mean_rgb[..., 2]
        lum_cube = 0.299 * cube[..., 0] + 0.587 * cube[..., 1] + 0.114 * cube[..., 2]
        lum_var = np.sum(np.where(valid[..., 0], (lum_cube - lum_mean) ** 2, 0.0), axis=0) / np.maximum(cnt[..., 0] - 1, 1)
        lum_sig = np.sqrt(np.maximum(lum_var, 1e-12))
        keep_px = np.all(valid, axis=-1) & (np.abs(lum_cube - lum_mean) <= sigma * lum_sig)
        keep = keep_px[..., None]
    else:
        sig = np.sqrt(np.maximum(var, 1e-12))
        keep = valid & (np.abs(cube - mean_rgb) <= sigma * sig)
    kept_cnt = np.sum(keep, axis=0)
    sums = np.sum(np.where(keep, cube, 0.0), axis=0, dtype=np.float64)
    out = np.where(kept_cnt >= min_kept, sums / np.maximum(kept_cnt, 1), mean_rgb)
    out = np.asarray(out, dtype=np.float32)
    out[cnt == 0] = np.nan
    return out


def percentile_clip(frames: Iterable[np.ndarray], low_pct: float = 15.0, high_pct: float = 15.0) -> np.ndarray:
    """Percentile clipping for small stacks (< 7 frames, PixInsight recommendation)."""
    seq = [np.asarray(f, dtype=np.float32) for f in frames]
    cube = np.stack(seq, axis=0)
    valid = np.isfinite(cube)
    with np.errstate(all="ignore"):
        med = np.nanmedian(np.where(valid, cube, np.nan), axis=0)
    abs_med = np.maximum(np.abs(med), 1e-6)
    lo_lim = med * (1.0 - low_pct / 100.0)
    hi_lim = med * (1.0 + high_pct / 100.0)
    keep = valid & (cube >= lo_lim - 1e-6) & (cube <= hi_lim + 1e-6)
    kept_cnt = np.sum(keep, axis=0)
    sums = np.sum(np.where(keep, cube, 0.0), axis=0, dtype=np.float64)
    out = np.where(kept_cnt >= 1, sums / np.maximum(kept_cnt, 1), med)
    out = np.asarray(out, dtype=np.float32)
    out[np.sum(valid, axis=0) == 0] = np.nan
    return out


def freeze_ground_stack(
    sky_aligned_frames: Iterable[np.ndarray],
    static_frames: Iterable[np.ndarray],
    sky_mask: np.ndarray,
    feather_px: float = 3.0,
) -> np.ndarray:
    """Sequator / StarFans style freeze-ground nightscape stack.

    Blends a Winsorized-clipped aligned-sky stack with a robust median static-foreground
    stack across a feathered sky mask (1.0 = sky, 0.0 = foreground).
    """
    sky_stack = winsorized_sigma_clip(sky_aligned_frames, sigma_low=3.0, sigma_high=2.5)
    fg_stack = stack_frames(static_frames, method="median")
    mask = np.clip(np.asarray(sky_mask, dtype=np.float32), 0.0, 1.0)
    if feather_px > 0:
        k = max(3, int(round(feather_px * 2)) | 1)
        mask = cv2.GaussianBlur(mask, (k, k), feather_px)
    if sky_stack.ndim == 3 and mask.ndim == 2:
        mask = mask[..., None]
    out = mask * sky_stack + (1.0 - mask) * fg_stack
    return np.asarray(out, dtype=np.float32)


def meteor_extract_composite(
    sky_aligned_frames: Iterable[np.ndarray],
    sigma_thresh: float = 5.0,
    min_streak_px: int = 12,
) -> tuple[np.ndarray, np.ndarray]:
    """StarFans style meteor extraction & clean-sky composite.

    1. Builds a clean sky baseline via Winsorized Sigma Clipping (rejecting meteors).
    2. Extracts transient positive residuals above sigma_thresh * background_sigma
       with connected-component area filtering (removes isolated hot pixels).
    3. Composites extracted meteor layer onto the clean sky baseline.
    Returns (composite, meteor_layer).
    """
    seq = [np.asarray(f, dtype=np.float32) for f in sky_aligned_frames]
    baseline = winsorized_sigma_clip(seq, sigma_low=3.0, sigma_high=2.2)
    cube = np.stack(seq, axis=0)
    # Robust per-pixel residual noise estimate
    res_all = cube - baseline
    with np.errstate(all="ignore"):
        mad = np.nanmedian(np.abs(res_all), axis=0)
    sig = np.maximum(1.4826 * mad, 1e-4)
    meteor_layer = np.zeros_like(baseline, dtype=np.float32)
    for frame in seq:
        res = np.maximum(frame - baseline, 0.0)
        if res.ndim == 3:
            lum_res = 0.299 * res[..., 0] + 0.587 * res[..., 1] + 0.114 * res[..., 2]
            lum_sig = 0.299 * sig[..., 0] + 0.587 * sig[..., 1] + 0.114 * sig[..., 2]
        else:
            lum_res = res
            lum_sig = sig
        hot = (lum_res > sigma_thresh * lum_sig).astype(np.uint8)
        n_labels, labels, stats, _ = cv2.connectedComponentsWithStats(hot, connectivity=8)
        keep_mask = np.zeros(hot.shape, dtype=bool)
        for lbl in range(1, n_labels):
            area = stats[lbl, cv2.CC_STAT_AREA]
            bw = stats[lbl, cv2.CC_STAT_WIDTH]
            bh = stats[lbl, cv2.CC_STAT_HEIGHT]
            extent = max(bw, bh)
            if area >= min_streak_px and extent >= 8:
                keep_mask |= (labels == lbl)
        if keep_mask.any():
            # Dilated feather: keep extracted streak core at 100%, feather only outer edge
            km_f = keep_mask.astype(np.float32)
            soft = np.maximum(km_f, cv2.GaussianBlur(km_f, (3, 3), 0.7))
            if res.ndim == 3:
                soft = soft[..., None]
            meteor_layer = np.maximum(meteor_layer, res * soft)
    composite = baseline + meteor_layer
    return np.asarray(composite, dtype=np.float32), np.asarray(meteor_layer, dtype=np.float32)


def star_trails_gap_fill(
    frames: Iterable[np.ndarray],
    fade_k: float = 1.0,
    gap_fill_radius: int = 1,
    gap_fill_strength: float = 0.85,
) -> np.ndarray:
    """Gap-tolerant star-trail lighten stack with optional comet fade.

    1. Accumulates max projection with optional exponential decay (fade_k <= 1.0).
    2. Applies directional morphological closing along bright arcs to bridge brief
       shutter-interval / cloud-passing gaps without blurring point stars.
    """
    seq = [np.asarray(f, dtype=np.float32) for f in frames]
    if len(seq) < 2:
        raise ValueError("at least two frames are required")
    acc = np.zeros_like(seq[0], dtype=np.float32)
    fade = float(np.clip(fade_k, 0.0, 1.0))
    for frame in seq:
        curr = np.where(np.isfinite(frame), np.maximum(frame, 0.0), 0.0)
        acc = np.maximum(acc * fade, curr)
    if gap_fill_radius <= 0 or gap_fill_strength <= 0.0:
        return acc
    # Directional 4-axis opposite-neighbor gap bridge: fills 1..r px collinear gaps
    # along H / V / diag1 / diag2 arcs without bloating isolated point stars.
    r = int(gap_fill_radius)
    h, w = acc.shape[:2]
    pad_w = ((r, r), (r, r), (0, 0)) if acc.ndim == 3 else ((r, r), (r, r))
    padded = np.pad(acc, pad_w, mode="edge")
    env = acc.copy()
    axes = [(0, r), (r, 0), (r, r), (r, -r)]
    for dy, dx in axes:
        n1 = padded[r + dy : r + dy + h, r + dx : r + dx + w]
        n2 = padded[r - dy : r - dy + h, r - dx : r - dx + w]
        env = np.maximum(env, np.minimum(n1, n2))
    diff = np.maximum(env - acc, 0.0)
    return np.asarray(acc + gap_fill_strength * diff, dtype=np.float32)


def calibrate_light(light: np.ndarray, master_dark: np.ndarray, master_flat: np.ndarray,
                    epsilon: float = 1e-6) -> np.ndarray:
    """Reference dark-subtract / flat-divide calibration in linear space.

    `master_dark` must already be bias-subtracted and exposure/temperature
    matched (or appropriately scaled); `master_flat` must already be bias- and
    dark-flat-corrected. This explicit contract prevents double subtraction.
    """
    light = np.asarray(light, dtype=np.float32)
    dark = np.asarray(master_dark, dtype=np.float32)
    flat = np.asarray(master_flat, dtype=np.float32)
    if light.shape != dark.shape or light.shape != flat.shape:
        raise ValueError("light, master_dark and master_flat must have identical shapes")
    valid = np.isfinite(light) & np.isfinite(dark) & np.isfinite(flat)
    if not np.isfinite(epsilon) or epsilon <= 0:
        raise ValueError("epsilon must be finite and positive")
    finite_flat = flat[np.isfinite(flat)]
    if finite_flat.size == 0:
        raise ValueError("master flat has no finite samples")
    flat_median = float(np.median(finite_flat))
    if flat_median <= epsilon:
        raise ValueError("master flat has no usable positive signal")
    normalized_flat = flat / flat_median
    safe_flat = np.maximum(normalized_flat, epsilon)
    out = np.full(light.shape, np.nan, dtype=np.float32)
    out[valid] = ((light[valid] - dark[valid]) / safe_flat[valid]).astype(np.float32)
    return out

def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--input", nargs="+", required=True, help="already registered FITS/TIFF/RAW/JPG frames")
    ap.add_argument("--method", choices=("mean", "median", "sigma_clip", "max"), default="sigma_clip")
    ap.add_argument("--output", required=True, help="output TIFF path")
    ap.add_argument("--sigma", type=float, default=3.0)
    ap.add_argument("--align-to-first", choices=("translation", "translation_masked", "affine", "star_catalog"),
                    help="register against first frame: translation, masked translation, affine ECC, or RANSAC star catalogue")
    args = ap.parse_args()
    from astro_benchmark import read_image
    frames = [read_image(Path(p), preserve_invalid=True) for p in args.input]
    alignment = []
    if args.align_to_first:
        if args.align_to_first == "affine" and any(not np.isfinite(frame).all() for frame in frames):
            raise SystemExit("affine ECC currently requires finite input frames; use translation_masked or star_catalog for FITS BLANK/NaN/Inf masks")
        reference = frames[0]
        registered = [reference]
        alignment.append({"method": args.align_to_first, "identity": True, "quality": 1.0})
        for frame in frames[1:]:
            if args.align_to_first == "star_catalog":
                aligned, valid_mask, matrix, quality, diagnostics = align_star_catalog(
                    reference, frame, return_diagnostics=True)
                alignment.append({"method": "star_catalog", "matrix_moving_to_reference": matrix.tolist(),
                                  "valid_output_pixels": int(np.count_nonzero(valid_mask)),
                                  "inlier_fraction": quality, "diagnostics": diagnostics})
            elif args.align_to_first == "affine":
                aligned, matrix, quality = align_affine(reference, frame)
                alignment.append({"method": "affine", "matrix_reference_to_moving": matrix.tolist(),
                                  "correlation": quality})
            elif args.align_to_first == "translation_masked":
                aligned, valid_mask, shift, quality = align_translation_masked(reference, frame)
                alignment.append({"method": "translation_masked", "shift_to_reference_px": list(shift),
                                  "valid_output_pixels": int(np.count_nonzero(valid_mask)),
                                  "response": quality})
            else:
                if not np.isfinite(reference).all() or not np.isfinite(frame).all():
                    raise SystemExit("translation requires finite inputs; use translation_masked for FITS BLANK/NaN/Inf masks")
                aligned, shift, quality = align_translation(reference, frame)
                alignment.append({"method": "translation", "shift_to_reference_px": list(shift),
                                  "response": quality})
            registered.append(aligned)
        frames = registered
    result = stack_frames(frames, args.method, args.sigma)
    try:
        import tifffile
        tifffile.imwrite(args.output, result.astype(np.float32))
    except ImportError:
        from PIL import Image
        arr16 = np.clip(result * 65535.0, 0, 65535).astype(np.uint16)
        Image.fromarray(arr16).save(args.output)
    print(json.dumps({"method": args.method, "frames": len(frames), "shape": list(result.shape),
                      "alignment": alignment if args.align_to_first else None,
                      "output": args.output}, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
