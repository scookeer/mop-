#!/usr/bin/env python3
"""Batch quality report for astrophotography image sequences.

Scores are relative to the supplied sequence, not absolute quality judgments.
Frames are never deleted or automatically excluded. Streak-oriented profiles
report diagnostics only because point-source FWHM ranking is not appropriate
for meteor/star-trail sequences.
"""
from __future__ import annotations

import argparse
import csv
import json
import math
import sys
from pathlib import Path
from typing import Any
import numpy as np

from astro_benchmark import analyze, read_image
from dataset_audit import SUPPORTED_SUFFIXES, sha256_file


SCORE_WEIGHTS = {
    "deep-sky": {
        "star_fwhm_median_px": 0.35,
        "star_ellipticity_median": 0.20,
        "noise_mad_sigma": 0.25,
        "background_tile_std": 0.20,
    },
    "widefield": {
        "star_fwhm_median_px": 0.30,
        "star_ellipticity_median": 0.25,
        "noise_mad_sigma": 0.25,
        "background_tile_std": 0.20,
    },
}


def discover_inputs(items: list[Path]) -> list[Path]:
    """Expand files/directories recursively, returning a stable unique list."""
    found: dict[str, Path] = {}
    for item in items:
        path = item.expanduser()
        if path.is_dir():
            candidates = (p for p in path.rglob("*") if p.is_file())
        else:
            candidates = (path,)
        for candidate in candidates:
            if candidate.suffix.lower() not in SUPPORTED_SUFFIXES:
                continue
            resolved = candidate.resolve()
            found[str(resolved)] = resolved
    return [found[key] for key in sorted(found)]


def _percentile_ranks(values: list[float]) -> list[float]:
    """Average-tie percentile ranks in [0, 1], where lower values rank better."""
    order = sorted(range(len(values)), key=lambda i: values[i])
    ranks = [0.0] * len(values)
    if len(values) <= 1:
        return ranks
    start = 0
    while start < len(order):
        end = start + 1
        while end < len(order) and values[order[end]] == values[order[start]]:
            end += 1
        average_rank = (start + end - 1) / 2
        percentile = average_rank / (len(values) - 1)
        for pos in range(start, end):
            ranks[order[pos]] = percentile
        start = end
    return ranks


def score_sequence(frames: list[dict[str, Any]], profile: str) -> None:
    """Attach relative score/rank/review labels in-place."""
    for frame in frames:
        frame["quality_score"] = None
        frame["quality_rank"] = None
        frame["review_flag"] = "not_scored"
    weights = SCORE_WEIGHTS.get(profile)
    if not weights:
        return
    valid_frames = [f for f in frames if f.get("analysis_status") == "ok"]
    if len(valid_frames) < 3:
        for frame in valid_frames:
            frame["review_flag"] = "insufficient_sequence_for_relative_score"
        return

    available = {
        key: weight for key, weight in weights.items()
        if sum(1 for f in valid_frames if isinstance(f.get(key), (int, float))
               and math.isfinite(float(f[key]))) >= 3
    }
    if len(available) < 2:
        for frame in valid_frames:
            frame["review_flag"] = "insufficient_metrics_for_relative_score"
        return

    for metric, weight in available.items():
        indices = [i for i, f in enumerate(valid_frames)
                   if isinstance(f.get(metric), (int, float)) and math.isfinite(float(f[metric]))]
        vals = [float(valid_frames[i][metric]) for i in indices]
        ranks = _percentile_ranks(vals)
        for i, rank in zip(indices, ranks):
            valid_frames[i].setdefault("metric_percentile_ranks", {})[metric] = round(rank, 6)

    scores: list[tuple[float, dict[str, Any]]] = []
    for frame in valid_frames:
        used_weight = 0.0
        penalty = 0.0
        for metric, weight in available.items():
            rank = frame.get("metric_percentile_ranks", {}).get(metric)
            if rank is not None:
                penalty += weight * rank
                used_weight += weight
        if used_weight:
            score = 100.0 * (1.0 - penalty / used_weight)
            frame["quality_score"] = round(score, 2)
            scores.append((score, frame))
    scores.sort(key=lambda pair: (-pair[0], pair[1]["file"]))
    n = len(scores)
    bottom_count = max(1, math.ceil(n * 0.2))
    bottom_start_rank = n - bottom_count + 1
    for rank, (_, frame) in enumerate(scores, start=1):
        frame["quality_rank"] = rank
        # This is a review prompt, not an exclusion decision.
        frame["review_flag"] = "review_bottom_quintile" if rank >= bottom_start_rank else "normal_review"



def _axial_angle_delta_deg(a: float, b: float) -> float:
    """Smallest difference between unoriented line angles in degrees."""
    delta = abs((float(a) - float(b)) % 180.0)
    return min(delta, 180.0 - delta)


def estimate_pairwise_translation(reference_path: Path, moving_path: Path,
                                   max_shift_fraction: float = 0.20) -> dict[str, Any]:
    """Estimate global XY translation from moving frame into reference coordinates.

    The returned dx/dy are the shifts to subtract from moving-frame feature
    coordinates. Phase correlation is intentionally translation-only; rotation,
    scale, parallax, rolling shutter and local distortion are not corrected.
    """
    import cv2

    reference = read_image(reference_path, preserve_invalid=True)
    moving = read_image(moving_path, preserve_invalid=True)
    if reference.shape != moving.shape:
        return {"status": "rejected", "reason": "dimension_mismatch",
                "reference_shape": list(reference.shape), "moving_shape": list(moving.shape)}
    valid = np.isfinite(reference) & np.isfinite(moving)
    if np.count_nonzero(valid) < max(256, int(reference.size * 0.25)):
        return {"status": "rejected", "reason": "insufficient_common_valid_pixels"}

    def prepare(image: np.ndarray) -> np.ndarray:
        finite = image[np.isfinite(image)]
        lo, hi = np.percentile(finite, [1.0, 99.5])
        if not math.isfinite(float(lo)) or not math.isfinite(float(hi)) or hi <= lo:
            raise ValueError("insufficient image contrast for phase correlation")
        normalized = np.clip((np.nan_to_num(image, nan=float(lo)) - lo) / (hi - lo), 0.0, 1.0)
        # Suppress broad background gradients while retaining point/streak structure.
        blur = cv2.GaussianBlur(normalized.astype(np.float32), (0, 0), 3.0)
        highpass = normalized.astype(np.float32) - blur
        return highpass

    try:
        ref = prepare(reference)
        mov = prepare(moving)
        h, w = ref.shape
        scale = min(1.0, 1024.0 / max(h, w))
        if scale < 1.0:
            size = (max(16, int(round(w * scale))), max(16, int(round(h * scale))))
            ref = cv2.resize(ref, size, interpolation=cv2.INTER_AREA)
            mov = cv2.resize(mov, size, interpolation=cv2.INTER_AREA)
        window = cv2.createHanningWindow((ref.shape[1], ref.shape[0]), cv2.CV_32F)
        (shift_x, shift_y), response = cv2.phaseCorrelate(ref, mov, window)
        shift_x /= scale
        shift_y /= scale
        max_shift = max(h, w) * max_shift_fraction
        if not all(math.isfinite(v) for v in (shift_x, shift_y, response)):
            return {"status": "rejected", "reason": "non_finite_estimate"}
        if response < 0.05:
            return {"status": "rejected", "reason": "low_phase_correlation_response",
                    "response": float(response)}
        if math.hypot(shift_x, shift_y) > max_shift:
            return {"status": "rejected", "reason": "shift_exceeds_safety_limit",
                    "estimated_shift_x_px": float(shift_x), "estimated_shift_y_px": float(shift_y),
                    "response": float(response)}
        # phaseCorrelate(reference, moving) reports moving relative to reference;
        # subtract this vector from moving coordinates to map them into reference.
        return {"status": "ok", "dx_to_subtract_px": float(shift_x),
                "dy_to_subtract_px": float(shift_y), "response": float(response),
                "scale": float(scale), "method": "opencv_phase_correlation_translation_only"}
    except Exception as exc:
        return {"status": "rejected", "reason": f"registration_error: {type(exc).__name__}: {exc}"}


def analyze_temporal_streaks(frames: list[dict[str, Any]],
                             max_link_distance_px: float = 48.0,
                             max_angle_delta_deg: float = 35.0) -> dict[str, Any]:
    """Link elongated components between adjacent frames using conservative geometry.

    This is a candidate association, not meteor/aircraft identification. Frames
    must already be in capture order and on a common, unregistered pixel grid.
    """
    valid = [f for f in frames if f.get("analysis_status") == "ok"]
    links: list[dict[str, Any]] = []
    stationary_links = moving_links = 0
    for frame_index in range(len(valid) - 1):
        left = valid[frame_index].get("streak_morphology", {}).get("largest_elongated_components", [])
        right = valid[frame_index + 1].get("streak_morphology", {}).get("largest_elongated_components", [])
        used_right: set[int] = set()
        candidates: list[tuple[float, int, int, float, float]] = []
        registration = valid[frame_index + 1].get("registration_to_previous", {})
        registration_ok = registration.get("status") == "ok"
        reg_dx = float(registration.get("dx_to_subtract_px", 0.0)) if registration_ok else 0.0
        reg_dy = float(registration.get("dy_to_subtract_px", 0.0)) if registration_ok else 0.0
        for li, a in enumerate(left):
            for ri, b in enumerate(right):
                # When registration is reliable, remove camera translation before
                # measuring object motion. Otherwise retain raw-grid behavior and
                # label the association as unregistered.
                dx = (float(b.get("centroid_x_px", 0.0)) - reg_dx) - float(a.get("centroid_x_px", 0.0))
                dy = (float(b.get("centroid_y_px", 0.0)) - reg_dy) - float(a.get("centroid_y_px", 0.0))
                distance = math.hypot(dx, dy)
                angle_delta = _axial_angle_delta_deg(a.get("orientation_deg", 0.0), b.get("orientation_deg", 0.0))
                if distance <= max_link_distance_px and angle_delta <= max_angle_delta_deg:
                    candidates.append((distance, li, ri, angle_delta, math.hypot(dx, dy)))
        used_left: set[int] = set()
        for distance, li, ri, angle_delta, displacement in sorted(candidates):
            if li in used_left or ri in used_right:
                continue
            used_left.add(li); used_right.add(ri)
            motion = "stationary_or_registered" if displacement <= 2.0 else "moving_candidate"
            if motion == "stationary_or_registered":
                stationary_links += 1
            else:
                moving_links += 1
            links.append({
                "from_frame": valid[frame_index].get("name"),
                "to_frame": valid[frame_index + 1].get("name"),
                "from_component_index": li, "to_component_index": ri,
                "centroid_displacement_px": round(displacement, 3),
                "orientation_delta_deg": round(angle_delta, 3),
                "registration_applied": registration_ok,
                "registration_response": registration.get("response") if registration_ok else None,
                "association": motion,
            })
    return {
        "method": "greedy adjacent-frame centroid proximity plus axial orientation gate",
        "frame_order": "lexicographic file order; verify this matches capture order",
        "requires_common_pixel_grid": False,
        "registration": "adjacent-frame translation phase correlation when available; otherwise raw coordinates",
        "max_link_distance_px": float(max_link_distance_px),
        "max_angle_delta_deg": float(max_angle_delta_deg),
        "candidate_link_count": len(links),
        "stationary_or_registered_link_count": stationary_links,
        "moving_candidate_link_count": moving_links,
        "links": links,
        "warning": "Candidate associations only. Translation compensation cannot correct rotation, scale, parallax, rolling shutter or local distortion. Rejected registration falls back to raw coordinates; no object identity or meteor/aircraft discrimination is claimed.",
    }


def build_report(inputs: list[Path], profile: str, max_stars: int = 500,
                 software: str = "StarStack sequence benchmark") -> dict[str, Any]:
    paths = discover_inputs(inputs)
    if not paths:
        raise ValueError("no supported image files found in the supplied inputs")
    frames: list[dict[str, Any]] = []
    for path in paths:
        record: dict[str, Any] = {
            "file": str(path), "name": path.name,
            "size_bytes": path.stat().st_size,
            "format": path.suffix.lower().lstrip("."),
            "sha256": sha256_file(path),
        }
        try:
            record.update(analyze(path, max_stars=max_stars))
            record["analysis_status"] = "ok"
        except Exception as exc:
            record["analysis_status"] = "error"
            record["error"] = f"{type(exc).__name__}: {exc}"
        if record.get("analysis_status") == "ok":
            streak = record.get("streak_morphology", {})
            record["streak_elongated_component_count"] = streak.get("elongated_component_count")
            record["streak_elongated_bright_pixel_fraction"] = streak.get("elongated_bright_pixel_fraction")
            record["streak_longest_major_axis_extent_px"] = streak.get("longest_major_axis_extent_px")
            record["streak_orientation_coherence_axial"] = streak.get("orientation_coherence_axial")
        frames.append(record)

    score_sequence(frames, profile)
    temporal_streaks = None
    if profile in ("meteor", "star-trails"):
        valid_indices = [i for i, f in enumerate(frames) if f.get("analysis_status") == "ok"]
        for pos, frame_index in enumerate(valid_indices):
            if pos == 0:
                frames[frame_index]["registration_to_previous"] = {"status": "reference_frame"}
                continue
            previous_index = valid_indices[pos - 1]
            frames[frame_index]["registration_to_previous"] = estimate_pairwise_translation(
                paths[previous_index], paths[frame_index])
        temporal_streaks = analyze_temporal_streaks(frames)
    ok = sum(f["analysis_status"] == "ok" for f in frames)
    return {
        "schema_version": 1,
        "software": software,
        "profile": profile,
        "input_file_count": len(frames),
        "analyzed_file_count": ok,
        "failed_file_count": len(frames) - ok,
        "scoring": {
            "method": "weighted within-sequence percentile rank; lower metric values rank better",
            "weights": SCORE_WEIGHTS.get(profile),
            "warning": "Relative heuristic only. Never auto-delete or auto-exclude frames. Inspect source frames and use a domain-appropriate profile.",
            "streak_profiles": "meteor and star-trails are diagnostic-only; point-source FWHM ranking is disabled. Per-frame connected-component morphology and optional translation-only temporal registration are reported; object identity still requires sequence-level review.",
        },
        "temporal_streak_analysis": temporal_streaks,
        "frames": frames,
    }


def write_csv(report: dict[str, Any], path: Path) -> None:
    columns = ["quality_rank", "quality_score", "review_flag", "analysis_status", "name",
               "format", "width", "height", "star_candidates", "star_fwhm_median_px", "star_ellipticity_median",
               "noise_mad_sigma", "background_tile_std", "invalid_pixel_fraction",
               "streak_elongated_component_count", "streak_elongated_bright_pixel_fraction",
               "streak_longest_major_axis_extent_px", "streak_orientation_coherence_axial",
               "streak_component_centroids_json", "size_bytes", "sha256", "file", "error"]
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8-sig", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=columns, extrasaction="ignore")
        writer.writeheader()
        rows = []
        for frame in report["frames"]:
            row = dict(frame)
            row["streak_component_centroids_json"] = json.dumps(
                frame.get("streak_morphology", {}).get("largest_elongated_components", []),
                ensure_ascii=False, separators=(",", ":"))
            rows.append(row)
        writer.writerows(rows)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", nargs="+", help="image files and/or directories; directories are scanned recursively")
    parser.add_argument("--profile", choices=("deep-sky", "widefield", "star-trails", "meteor", "diagnostic-only"), default="diagnostic-only")
    parser.add_argument("--max-stars", type=int, default=500)
    parser.add_argument("--software", default="StarStack sequence benchmark")
    parser.add_argument("--json", required=True, dest="json_path", help="output JSON report")
    parser.add_argument("--csv", dest="csv_path", help="optional spreadsheet-friendly CSV report")
    args = parser.parse_args(argv)
    try:
        report = build_report([Path(p) for p in args.inputs], args.profile,
                              max_stars=max(1, args.max_stars), software=args.software)
        out = Path(args.json_path)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        if args.csv_path:
            write_csv(report, Path(args.csv_path))
        print(f"sequence report: {report['analyzed_file_count']}/{report['input_file_count']} analyzed; JSON={out}")
        if args.csv_path:
            print(f"CSV={args.csv_path}")
        return 0 if report["failed_file_count"] == 0 else 1
    except Exception as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
