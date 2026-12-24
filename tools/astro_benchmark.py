#!/usr/bin/env python3
"""StarStack external image benchmark helper.

Reads common raster images and simple 2-D / RGB FITS files, then reports
repeatable, scale-robust image diagnostics. Metrics are comparative indicators,
not substitutes for visual inspection or photometric calibration.
"""
from __future__ import annotations

import argparse
import json
import math
import struct
import sys
from pathlib import Path
from typing import Any

import numpy as np
from PIL import Image
try:
    import tifffile
except ImportError:
    tifffile = None


def _fits_value(card: str) -> Any:
    raw = card[10:80].split("/")[0].strip()
    if not raw:
        return None
    if raw.startswith("'"):
        return raw.strip("'").strip()
    if raw in ("T", "F"):
        return raw == "T"
    try:
        return float(raw.replace("D", "E")) if any(c in raw for c in ".EeDd") else int(raw)
    except ValueError:
        return raw


def read_fits(path: Path) -> np.ndarray:
    """Read a primary-image FITS HDU with BITPIX 8/16/32/64/-32/-64."""
    with path.open("rb") as f:
        header: dict[str, Any] = {}
        header_bytes = 0
        found_end = False
        while not found_end:
            block = f.read(2880)
            if len(block) != 2880:
                raise ValueError(f"{path}: truncated FITS header")
            header_bytes += 2880
            for off in range(0, 2880, 80):
                card = block[off:off + 80].decode("ascii", errors="replace")
                key = card[:8].strip()
                if key == "END":
                    found_end = True
                    break
                if key and card[8:10] == "= ":
                    header[key] = _fits_value(card)
        naxis = int(header.get("NAXIS", 0))
        if naxis not in (2, 3):
            raise ValueError(f"{path}: only 2-D or 3-D primary FITS images are supported (NAXIS={naxis})")
        dims = [int(header.get(f"NAXIS{i}", 0)) for i in range(1, naxis + 1)]
        if any(d <= 0 for d in dims):
            raise ValueError(f"{path}: invalid FITS dimensions {dims}")
        bitpix = int(header.get("BITPIX", 0))
        dtypes = {8: np.dtype("u1"), 16: np.dtype(">i2"), 32: np.dtype(">i4"),
                  64: np.dtype(">i8"), -32: np.dtype(">f4"), -64: np.dtype(">f8")}
        if bitpix not in dtypes:
            raise ValueError(f"{path}: unsupported FITS BITPIX={bitpix}")
        count = math.prod(dims)
        data = np.fromfile(f, dtype=dtypes[bitpix], count=count)
        if data.size != count:
            raise ValueError(f"{path}: truncated FITS data; expected {count} samples, got {data.size}")
        # Compare BLANK against raw integer samples before BSCALE/BZERO.
        blank = header.get("BLANK") if bitpix > 0 else None
        if blank is not None:
            if not isinstance(blank, int):
                raise ValueError(f"{path}: BLANK must be an integer for BITPIX={bitpix}")
            limits = {8: (0, 255), 16: (-32768, 32767), 32: (-2147483648, 2147483647),
                      64: (-9223372036854775808, 9223372036854775807)}
            lo, hi = limits[bitpix]
            if not lo <= blank <= hi:
                raise ValueError(f"{path}: BLANK={blank} is outside BITPIX={bitpix} range")
            invalid = data == blank
        else:
            invalid = np.zeros(data.shape, dtype=bool)
        arr = data.astype(np.float64).reshape(tuple(reversed(dims)))
        if np.any(invalid):
            arr.reshape(-1)[invalid] = np.nan
        bscale = float(header.get("BSCALE", 1.0))
        bzero = float(header.get("BZERO", 0.0))
        if not math.isfinite(bscale) or not math.isfinite(bzero):
            raise ValueError(f"{path}: BSCALE/BZERO must be finite")
        if bscale != 1.0 or bzero != 0.0:
            arr = arr * bscale + bzero
        arr = arr.astype(np.float32)
        if arr.ndim == 3:
            # FITS RGB planes: NAXIS1=width, NAXIS2=height, NAXIS3=channels.
            if arr.shape[0] in (1, 3, 4):
                arr = np.moveaxis(arr, 0, -1)
            elif arr.shape[-1] not in (1, 3, 4):
                raise ValueError(f"{path}: unsupported 3-D FITS channel layout {arr.shape}")
        return arr


def read_image(path: Path, preserve_invalid: bool = False) -> np.ndarray:
    ext = path.suffix.lower()
    raw_exts = {".3fr", ".arw", ".cr2", ".cr3", ".dng", ".erf", ".iiq", ".mef",
                ".mos", ".mrw", ".nef", ".nrw", ".orf", ".pef", ".raf", ".raw",
                ".rw2", ".sr2", ".srf", ".srw", ".x3f"}
    if ext in (".fit", ".fits", ".fts"):
        arr = read_fits(path)
    elif ext in (".tif", ".tiff"):
        if tifffile is not None:
            arr = tifffile.imread(path)
        else:
            with Image.open(path) as im:
                arr = np.asarray(im)
    elif ext in raw_exts:
        try:
            import rawpy
        except ImportError as exc:
            raise RuntimeError("RAW 输入需要安装 rawpy：pip install rawpy") from exc
        with rawpy.imread(str(path)) as raw:
            # Linear demosaic for measurement; disable auto-brightening and gamma.
            arr = raw.postprocess(
                output_bps=16,
                gamma=(1.0, 1.0),
                no_auto_bright=True,
                use_camera_wb=False,
                use_auto_wb=False,
                output_color=rawpy.ColorSpace.sRGB,
            )
    else:
        with Image.open(path) as im:
            arr = np.asarray(im)
    arr = np.asarray(arr)
    if arr.ndim == 2:
        gray = arr.astype(np.float32, copy=False)
    elif arr.ndim == 3 and arr.shape[-1] in (1, 2, 3, 4):
        rgb = arr[..., :3].astype(np.float32, copy=False)
        if rgb.shape[-1] == 1:
            gray = rgb[..., 0]
        else:
            # Luminance proxy; metrics are comparative, not colorimetry.
            gray = rgb[..., 0] * 0.2126 + rgb[..., 1] * 0.7152 + rgb[..., 2] * 0.0722
    elif arr.ndim == 3 and arr.shape[0] in (1, 3, 4):
        rgb = np.moveaxis(arr[:3], 0, -1).astype(np.float32, copy=False)
        gray = rgb[..., 0] * 0.2126 + rgb[..., 1] * 0.7152 + rgb[..., 2] * 0.0722
    else:
        raise ValueError(f"{path}: unsupported image shape {arr.shape}")
    if gray.ndim != 2 or min(gray.shape) < 16:
        raise ValueError(f"{path}: image too small or invalid: {gray.shape}")
    gray = gray.astype(np.float32, copy=False)
    if preserve_invalid:
        return gray
    return np.nan_to_num(gray, nan=0.0, posinf=0.0, neginf=0.0).astype(np.float32, copy=False)


def _robust_sigma(values: np.ndarray) -> float:
    med = float(np.median(values))
    return float(1.4826 * np.median(np.abs(values - med)))


def _analyze_streak_morphology(gray: np.ndarray, valid: np.ndarray, background: float, noise: float,
                                p999: float) -> dict[str, Any]:
    """Describe bright elongated structures without assigning an image-quality score.

    This is a single-image morphology diagnostic. It cannot identify a meteor or
    prove star-trail continuity across a time sequence; those require provenance
    and temporal/source-frame review.
    """
    import cv2

    threshold = background + max(5.0 * max(noise, 1e-12), (p999 - background) * 0.08)
    mask = (valid & (gray >= threshold)).astype(np.uint8)
    count, labels, stats, _ = cv2.connectedComponentsWithStats(mask, connectivity=8)
    components: list[dict[str, float]] = []
    elongated_area = 0
    total_bright_area = 0
    orientation_vectors: list[complex] = []
    orientation_weights: list[float] = []
    for label in range(1, count):
        area = int(stats[label, cv2.CC_STAT_AREA])
        if area < 5:
            continue
        ys, xs = np.nonzero(labels == label)
        if xs.size < 5:
            continue
        x = xs.astype(np.float64) - float(np.mean(xs))
        y = ys.astype(np.float64) - float(np.mean(ys))
        cov_xx = float(np.mean(x * x))
        cov_yy = float(np.mean(y * y))
        cov_xy = float(np.mean(x * y))
        trace = cov_xx + cov_yy
        disc = math.sqrt(max(0.0, (cov_xx - cov_yy) ** 2 + 4.0 * cov_xy ** 2))
        major = max(0.0, (trace + disc) / 2.0)
        minor = max(0.0, (trace - disc) / 2.0)
        if major <= 1e-12:
            continue
        elongation = 1.0 - math.sqrt(minor / major) if minor > 0 else 1.0
        orientation = 0.5 * math.atan2(2.0 * cov_xy, cov_xx - cov_yy)
        major_axis_extent = 4.0 * math.sqrt(major)
        total_bright_area += area
        if elongation >= 0.75 and major_axis_extent >= 8.0:
            elongated_area += area
            orientation_vectors.append(complex(math.cos(2.0 * orientation), math.sin(2.0 * orientation)))
            orientation_weights.append(float(area))
            components.append({"area_px": float(area), "elongation": float(elongation),
                               "centroid_x_px": float(np.mean(xs)), "centroid_y_px": float(np.mean(ys)),
                               "major_axis_extent_px": float(major_axis_extent),
                               "orientation_deg": float((math.degrees(orientation) + 180.0) % 180.0)})
    weight_sum = float(sum(orientation_weights))
    if weight_sum > 0:
        coherence = abs(sum(v * w for v, w in zip(orientation_vectors, orientation_weights))) / weight_sum
    else:
        coherence = None
    components.sort(key=lambda c: (-c["major_axis_extent_px"], -c["area_px"]))
    valid_count = max(1, int(np.count_nonzero(valid)))
    return {
        "threshold_above_background": float(threshold - background),
        "bright_component_count": int(max(0, count - 1)),
        "elongated_component_count": len(components),
        "elongated_bright_pixel_fraction": float(elongated_area / valid_count),
        "elongated_fraction_of_bright_components_area": float(elongated_area / total_bright_area) if total_bright_area else 0.0,
        "longest_major_axis_extent_px": components[0]["major_axis_extent_px"] if components else None,
        "orientation_coherence_axial": float(coherence) if coherence is not None else None,
        "largest_elongated_components": components[:20],
        "interpretation": "Morphology diagnostics only; not a meteor classifier, trail-continuity score, or universal quality ranking.",
    }


def analyze(path: Path, max_stars: int = 500) -> dict[str, Any]:
    gray = read_image(path, preserve_invalid=True)
    h, w = gray.shape
    valid = np.isfinite(gray)
    # Invalid FITS BLANK / NaN / Inf samples must not become black pixels or
    # contaminate noise, star detection, or background statistics.
    finite = gray[valid]
    if finite.size == 0:
        raise ValueError(f"{path}: no finite pixels")
    bg = float(np.median(finite))
    p95, p99, p999 = [float(x) for x in np.percentile(finite, [95, 99, 99.9])]
    peak = float(np.max(finite))
    # Estimate noise after removing coarse tile background. This is less sensitive
    # to sky gradients than measuring MAD over the whole frame.
    gy, gx = 12, 16
    residual_chunks = []
    tile_medians = []
    for iy in range(gy):
        for ix in range(gx):
            y0, y1 = iy * h // gy, (iy + 1) * h // gy
            x0, x1 = ix * w // gx, (ix + 1) * w // gx
            tile = gray[y0:y1, x0:x1]
            tile_valid = tile[np.isfinite(tile)]
            if tile_valid.size:
                tm = float(np.median(tile_valid))
                tile_medians.append(tm)
                # Sample only valid residuals, bounded to ~4096 per tile.
                flat = tile_valid.ravel()
                stride = max(1, flat.size // 4096)
                residual_chunks.append((flat[::stride] - tm).astype(np.float32, copy=False))
    residuals = np.concatenate(residual_chunks) if residual_chunks else finite
    noise = _robust_sigma(residuals)
    peak_fraction = float(np.count_nonzero(valid & (gray == peak)) / finite.size)
    streak_morphology = _analyze_streak_morphology(gray, valid, bg, noise, p999)

    # Star candidates: local maxima above a robust threshold. Invalid pixels are
    # filled with the measured background only for morphology, then excluded.
    import cv2
    sig = max(noise, 1e-12)
    threshold = bg + max(5.0 * sig, (p999 - bg) * 0.08)
    morphology_image = np.where(valid, gray, bg).astype(np.float32, copy=False)
    local_max = cv2.dilate(morphology_image, np.ones((3, 3), np.uint8))
    if sig <= 1e-12 or p999 <= bg + 1e-12:
        candidates = np.empty((0, 2), dtype=np.int64)
    else:
        candidates = np.argwhere(valid & (gray >= threshold) &
                                 (gray >= local_max - max(sig * 0.05, 1e-12)))
    star_candidate_count = int(len(candidates))
    if candidates.size:
        vals = gray[candidates[:, 0], candidates[:, 1]]
        order = np.argsort(vals)[::-1][:max_stars]
        candidates = candidates[order]
        vals = vals[order]
    widths: list[float] = []
    roundness_values: list[float] = []
    fluxes: list[float] = []
    for (y, x), val in zip(candidates, vals if candidates.size else []):
        if x < 5 or y < 5 or x >= w - 5 or y >= h - 5:
            continue
        patch = gray[y - 4:y + 5, x - 4:x + 5].astype(np.float64)
        if not np.isfinite(patch).all():
            continue
        weights = np.maximum(patch - bg, 0.0)
        total = float(weights.sum())
        if total <= 0:
            continue
        yy, xx = np.mgrid[-4:5, -4:5]
        cx = float((weights * xx).sum() / total)
        cy = float((weights * yy).sum() / total)
        dx, dy = xx - cx, yy - cy
        cov_xx = float((weights * dx * dx).sum() / total)
        cov_yy = float((weights * dy * dy).sum() / total)
        cov_xy = float((weights * dx * dy).sum() / total)
        var = (cov_xx + cov_yy) / 2.0
        discriminant = math.sqrt(max(0.0, (cov_xx - cov_yy) ** 2 + 4.0 * cov_xy ** 2))
        major = max(0.0, (cov_xx + cov_yy + discriminant) / 2.0)
        minor = max(0.0, (cov_xx + cov_yy - discriminant) / 2.0)
        if math.isfinite(var) and 0.05 < var < 40.0 and major > 0.0:
            widths.append(2.35482 * math.sqrt(var))
            roundness_values.append(1.0 - math.sqrt(minor / major))
            fluxes.append(float(val - bg))
    # Coarse background uniformity: median of 16x12 tiles, measured as robust spread.
    tiles = []
    for iy in range(gy):
        for ix in range(gx):
            y0, y1 = iy * h // gy, (iy + 1) * h // gy
            x0, x1 = ix * w // gx, (ix + 1) * w // gx
            tile = gray[y0:y1, x0:x1]
            tile_valid = tile[np.isfinite(tile)]
            if tile_valid.size:
                tiles.append(float(np.median(tile_valid)))
    grad = float(np.std(np.asarray(tiles, dtype=np.float64))) if tiles else 0.0
    return {
        "file": str(path), "width": int(w), "height": int(h),
        "invalid_pixel_count": int(gray.size - finite.size),
        "invalid_pixel_fraction": float((gray.size - finite.size) / gray.size),
        "background_median": bg, "noise_mad_sigma": noise,
        "p95": p95, "p99": p99, "p99_9": p999, "peak": peak,
        "global_peak_pixel_fraction": peak_fraction,
        "star_candidates": star_candidate_count,
        "star_fwhm_median_px": float(np.median(widths)) if widths else None,
        "star_ellipticity_median": float(np.median(roundness_values)) if roundness_values else None,
        "bright_star_snr_proxy_median": float(np.median(fluxes) / sig) if fluxes and sig > 0 else None,
        "background_tile_std": grad,
        "streak_morphology": streak_morphology,
        "notes": "Relative indicators only. Compare same source frames, crop, scale and linear output; inspect images visually.",
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("images", nargs="+", help="JPG/PNG/TIFF/FITS output images to compare")
    ap.add_argument("--json", dest="json_path", help="write machine-readable JSON report")
    ap.add_argument("--max-stars", type=int, default=500)
    args = ap.parse_args()
    results = []
    for name in args.images:
        p = Path(name)
        try:
            results.append(analyze(p, max_stars=max(1, args.max_stars)))
        except Exception as exc:
            print(f"ERROR {p}: {exc}", file=sys.stderr)
            return 2
    print("file,width,height,invalid_pixel_fraction,noise_mad_sigma,star_candidates,star_fwhm_median_px,background_tile_std,global_peak_pixel_fraction")
    for r in results:
        print(",".join(str(r[k]) for k in ("file", "width", "height", "invalid_pixel_fraction", "noise_mad_sigma", "star_candidates", "star_fwhm_median_px", "background_tile_std", "global_peak_pixel_fraction")))
    if args.json_path:
        Path(args.json_path).write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
