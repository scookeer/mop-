#!/usr/bin/env python3
"""Compare stacking outputs only when source sequence and geometry match.

Manifest schema:
{
  "schema_version": 1,
  "source_sequence_id": "dataset-id/sequence-id",
  "source_frame_sha256": ["<64-hex>", ...],
  "outputs": [
    {"software": "StarStack", "version": "...", "file": "...", "settings": {...}},
    {"software": "Siril", "version": "...", "file": "...", "settings": {...}}
  ]
}

This tool does not rank a universal winner. It reports aligned-geometry,
photometrically-normalized diagnostics and preserves each software's native
output. Inputs must have identical dimensions and the same source-frame hash set.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import sys
from pathlib import Path
from typing import Any

import numpy as np
from astro_benchmark import analyze, read_image


def _sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open('rb') as f:
        for block in iter(lambda: f.read(1024 * 1024), b''):
            h.update(block)
    return h.hexdigest()


def load_manifest(path: Path) -> dict[str, Any]:
    data = json.loads(path.read_text(encoding='utf-8'))
    if not isinstance(data, dict) or data.get('schema_version') not in (1, 2):
        raise ValueError('manifest schema_version must be 1 or 2')
    seq = data.get('source_sequence_id')
    version = data.get('schema_version')
    hashes = data.get('source_frame_sha256')
    frames = data.get('source_frames')
    outputs = data.get('outputs')
    if not isinstance(seq, str) or not seq.strip():
        raise ValueError('source_sequence_id is required')
    if version not in (1, 2):
        raise ValueError('unsupported manifest schema_version')
    if version == 2:
        if not isinstance(frames, list) or not frames:
            raise ValueError('schema_version 2 requires non-empty source_frames')
        for i, frame in enumerate(frames):
            if not isinstance(frame, dict) or not str(frame.get('file', '')).strip():
                raise ValueError(f'source_frames[{i}] requires file')
            digest = frame.get('sha256')
            if not isinstance(digest, str) or len(digest) != 64 or any(c not in '0123456789abcdefABCDEF' for c in digest):
                raise ValueError(f'source_frames[{i}].sha256 must be a 64-character SHA-256 hex string')
        frame_hashes = [x['sha256'].lower() for x in frames]
        if len(set(frame_hashes)) != len(frame_hashes):
            raise ValueError('duplicate source frame hashes are not allowed')
        if hashes is not None and sorted(x.lower() for x in hashes) != sorted(frame_hashes):
            raise ValueError('source_frame_sha256 does not match source_frames entries')
    if not isinstance(hashes, list) or not hashes:
        if version == 2:
            data['source_frame_sha256'] = [x['sha256'] for x in frames]
            hashes = data['source_frame_sha256']
        else:
            raise ValueError('source_frame_sha256 must be a non-empty list')
    if any(not isinstance(x, str) or len(x) != 64 or any(c not in '0123456789abcdefABCDEF' for c in x) for x in hashes):
        raise ValueError('every source frame hash must be a 64-character SHA-256 hex string')
    if len(set(x.lower() for x in hashes)) != len(hashes):
        raise ValueError('duplicate source frame hashes are not allowed')
    if not isinstance(outputs, list) or len(outputs) < 2:
        raise ValueError('at least two software outputs are required')
    for i, item in enumerate(outputs):
        if not isinstance(item, dict) or not str(item.get('software', '')).strip() or not str(item.get('file', '')).strip():
            raise ValueError(f'outputs[{i}] requires software and file')
        if version == 2:
            consumed = item.get('consumed_source_frame_sha256')
            if not isinstance(consumed, list) or not consumed:
                raise ValueError(f'outputs[{i}] requires consumed_source_frame_sha256')
            if sorted(str(x).lower() for x in consumed) != sorted(x.lower() for x in hashes):
                raise ValueError(f'outputs[{i}] consumed source-frame hashes do not match the declared sequence')
    return data


def _pair_metrics(reference: np.ndarray, candidate: np.ndarray) -> dict[str, Any]:
    valid = np.isfinite(reference) & np.isfinite(candidate)
    count = int(np.count_nonzero(valid))
    if count < 256:
        raise ValueError('fewer than 256 mutually finite pixels')
    x = reference[valid].astype(np.float64)
    y = candidate[valid].astype(np.float64)
    # Robustly cap extreme samples for fitting; residual metrics still use all valid pixels.
    lo_x, hi_x = np.percentile(x, [1, 99])
    lo_y, hi_y = np.percentile(y, [1, 99])
    fit = (x >= lo_x) & (x <= hi_x) & (y >= lo_y) & (y <= hi_y)
    xf, yf = x[fit], y[fit]
    if xf.size < 128 or float(np.var(xf)) <= 1e-20:
        gain, offset = 1.0, float(np.median(y) - np.median(x))
    else:
        gain, offset = (float(v) for v in np.polyfit(xf, yf, 1))
    residual = y - (gain * x + offset)
    rmse = float(np.sqrt(np.mean(residual * residual)))
    mae = float(np.mean(np.abs(residual)))
    denom = float(np.sqrt(np.mean((y - float(np.mean(y))) ** 2)))
    nrmse = rmse / denom if denom > 1e-12 else None
    corr = float(np.corrcoef(x, y)[0, 1]) if np.std(x) > 1e-12 and np.std(y) > 1e-12 else None

    # Gradient residual is less sensitive to a uniform exposure offset.
    ref_fill = np.where(np.isfinite(reference), reference, 0).astype(np.float64)
    can_fill = np.where(np.isfinite(candidate), candidate, 0).astype(np.float64)
    gx_r, gy_r = np.diff(ref_fill, axis=1), np.diff(ref_fill, axis=0)
    gx_c, gy_c = np.diff(can_fill, axis=1), np.diff(can_fill, axis=0)
    vx = np.isfinite(reference[:, 1:]) & np.isfinite(reference[:, :-1]) & np.isfinite(candidate[:, 1:]) & np.isfinite(candidate[:, :-1])
    vy = np.isfinite(reference[1:, :]) & np.isfinite(reference[:-1, :]) & np.isfinite(candidate[1:, :]) & np.isfinite(candidate[:-1, :])
    grad_parts = []
    if np.any(vx): grad_parts.append((gx_c[vx] - gain * gx_r[vx]) ** 2)
    if np.any(vy): grad_parts.append((gy_c[vy] - gain * gy_r[vy]) ** 2)
    grad_rmse = float(np.sqrt(np.mean(np.concatenate(grad_parts)))) if grad_parts else None
    return {
        'mutually_finite_pixels': count,
        'candidate_from_reference_linear_gain': gain,
        'candidate_from_reference_linear_offset': offset,
        'photometric_fit_rmse': rmse,
        'photometric_fit_mae': mae,
        'photometric_fit_nrmse': nrmse,
        'pixel_correlation': corr,
        'gradient_residual_rmse': grad_rmse,
        'interpretation': 'Lower residuals indicate closer pixel/gradient agreement with the selected reference, not universally better astronomical quality.',
    }


def compare_manifest(manifest_path: Path) -> dict[str, Any]:
    manifest = load_manifest(manifest_path)
    base = manifest_path.resolve().parent
    loaded: list[dict[str, Any]] = []
    expected_hashes = sorted(x.lower() for x in manifest['source_frame_sha256'])
    verified_source_frames = []
    if manifest['schema_version'] == 2:
        for frame in manifest['source_frames']:
            source_path = Path(frame['file'])
            if not source_path.is_absolute(): source_path = base / source_path
            source_path = source_path.resolve()
            if not source_path.is_file():
                raise FileNotFoundError(f"source frame not found: {source_path}")
            actual_hash = _sha256(source_path)
            expected_hash = frame['sha256'].lower()
            if actual_hash != expected_hash:
                raise ValueError(f"source frame SHA-256 mismatch: {source_path} expected={expected_hash} actual={actual_hash}")
            verified_source_frames.append({'file': str(source_path), 'sha256': actual_hash, 'size_bytes': source_path.stat().st_size})
    for item in manifest['outputs']:
        p = Path(item['file'])
        if not p.is_absolute(): p = base / p
        p = p.resolve()
        if not p.is_file(): raise FileNotFoundError(f"output file not found: {p}")
        arr = read_image(p, preserve_invalid=True)
        metrics = analyze(p)
        loaded.append({
            'software': str(item['software']), 'version': item.get('version'),
            'file': str(p), 'output_sha256': _sha256(p),
            'width': int(arr.shape[1]), 'height': int(arr.shape[0]),
            'invalid_pixel_fraction': float(np.mean(~np.isfinite(arr))),
            'image_metrics': metrics, 'settings': item.get('settings', {}),
            'image': arr,
        })
    dims = {(x['width'], x['height']) for x in loaded}
    if len(dims) != 1:
        raise ValueError(f'output geometry mismatch; all outputs must share width/height, got {sorted(dims)}')
    # The selected reference is explicit and stable: first output in the manifest.
    reference = loaded[0]
    results = []
    for item in loaded:
        pair = {'software': item['software'], 'version': item['version'], 'file': item['file'],
                'output_sha256': item['output_sha256'], 'width': item['width'], 'height': item['height'],
                'image_metrics': item['image_metrics'], 'settings': item['settings']}
        if item is reference:
            pair['comparison_to_reference'] = {'is_reference': True}
        else:
            pair['comparison_to_reference'] = _pair_metrics(reference['image'], item['image'])
        results.append(pair)
    return {
        'schema_version': 1,
        'source_sequence_id': manifest['source_sequence_id'],
        'source_frame_sha256': expected_hashes,
        'source_frame_count': len(expected_hashes),
        'source_frame_verification': {
            'status': 'verified' if manifest['schema_version'] == 2 else 'declared_only_unverified',
            'verified_count': len(verified_source_frames),
            'frames': verified_source_frames,
        },
        'reference_software': reference['software'],
        'output_geometry': {'width': reference['width'], 'height': reference['height']},
        'outputs': results,
        'guardrails': [
            'Schema v2 verifies each local source-frame file against SHA-256 and requires each output to declare the same consumed hash set; this still cannot independently prove application internals.',
            'Schema v1 only records declared hashes and does not verify source files or actual application inputs; treat it as an unverified legacy manifest.',
            'Outputs with different dimensions are rejected; crop, rotation, registration and resampling must be standardized before comparison.',
            'Pixel residuals are photometrically normalized by a fitted linear gain/offset and measure similarity to the reference, not absolute quality.',
            'Use native linear outputs with matching bit depth/transfer function where possible; nonlinear tone curves can invalidate noise and photometric comparisons.',
            'Star trails and meteor composites need target-specific visual/structural review; point-source metrics alone are insufficient.',
        ],
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('manifest', help='JSON manifest describing the identical source sequence and software outputs')
    ap.add_argument('--json', required=True, dest='json_path')
    args = ap.parse_args(argv)
    try:
        report = compare_manifest(Path(args.manifest))
        out = Path(args.json_path); out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
        print(f"compared {len(report['outputs'])} outputs from {report['source_frame_count']} source frames; report={out}")
        return 0
    except Exception as exc:
        print(f'ERROR: {exc}', file=sys.stderr)
        return 2

if __name__ == '__main__':
    raise SystemExit(main())
