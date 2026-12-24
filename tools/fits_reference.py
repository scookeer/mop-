"""Small, strict FITS primary-image reader used as a benchmark oracle.

This is NOT wired into the Android/Rust production importer. It deliberately
supports only 2-D mono images and 3-D planar RGB images (NAXIS3 == 3).
"""
from __future__ import annotations

from pathlib import Path
from typing import BinaryIO
import math
import re

import numpy as np

_BLOCK = 2880
_CARD = 80


def _value(card: bytes):
    raw = card[10:80].decode("ascii", errors="strict").strip()
    if not raw:
        return None
    if raw.startswith("'"):
        # FITS strings escape a quote by doubling it.
        out = []
        i = 1
        while i < len(raw):
            if raw[i] == "'":
                if i + 1 < len(raw) and raw[i + 1] == "'":
                    out.append("'"); i += 2; continue
                break
            out.append(raw[i]); i += 1
        return "".join(out).strip()
    raw = raw.split("/", 1)[0].strip().replace("D", "E").replace("d", "e")
    if raw in ("T", "F"):
        return raw == "T"
    try:
        return int(raw)
    except ValueError:
        try:
            return float(raw)
        except ValueError:
            return raw


def _read_header(stream: BinaryIO) -> tuple[dict, int]:
    header = {}
    consumed = 0
    ended = False
    while not ended:
        block = stream.read(_BLOCK)
        if len(block) != _BLOCK:
            raise ValueError("FITS header truncated before END card")
        consumed += _BLOCK
        for off in range(0, _BLOCK, _CARD):
            card = block[off:off + _CARD]
            key = card[:8].decode("ascii", errors="strict").strip()
            if key == "END":
                ended = True
                break
            if key and card[8:10] == b"= ":
                header[key] = _value(card)
    return header, consumed


def read_fits_primary(path: str | Path) -> tuple[np.ndarray, dict]:
    """Read primary FITS image into float32 HWC RGB, preserving linear values.

    FITS integer values are converted with physical = raw * BSCALE + BZERO.
    ROWORDER='TOP-DOWN' leaves rows as stored; 'BOTTOM-UP' flips vertically.
    When ROWORDER is absent, standard FITS bottom-up display convention is used.
    Integer BLANK values become NaN so callers cannot silently treat them as data.
    """
    path = Path(path)
    with path.open("rb") as stream:
        header, data_offset = _read_header(stream)
        if header.get("SIMPLE") is not True:
            raise ValueError("not a standard SIMPLE FITS primary HDU")
        bitpix = header.get("BITPIX")
        dtype_map = {
            8: np.dtype("u1"), 16: np.dtype(">i2"), 32: np.dtype(">i4"),
            64: np.dtype(">i8"), -32: np.dtype(">f4"), -64: np.dtype(">f8"),
        }
        if bitpix not in dtype_map:
            raise ValueError(f"unsupported BITPIX: {bitpix}")
        naxis = header.get("NAXIS")
        if naxis not in (2, 3):
            raise ValueError(f"only NAXIS=2 or 3 is supported, got {naxis}")
        width, height = header.get("NAXIS1"), header.get("NAXIS2")
        if not isinstance(width, int) or not isinstance(height, int) or width <= 0 or height <= 0:
            raise ValueError("invalid FITS image dimensions")
        planes = 1
        if naxis == 3:
            planes = header.get("NAXIS3")
            if planes != 3:
                raise ValueError(f"only planar RGB NAXIS3=3 is supported, got {planes}")
        count = width * height * planes
        if count > 1_000_000_000:
            raise ValueError("FITS image exceeds safety pixel limit")
        dtype = dtype_map[bitpix]
        expected = count * dtype.itemsize
        stream.seek(0, 2)
        file_size = stream.tell()
        if file_size - data_offset < expected:
            raise ValueError(f"truncated FITS image data: need {expected} bytes")
        stream.seek(data_offset)
        raw_bytes = stream.read(expected)
        if len(raw_bytes) != expected:
            raise ValueError("truncated FITS image data")

    raw = np.frombuffer(raw_bytes, dtype=dtype, count=count)
    blank = header.get("BLANK") if bitpix > 0 else None
    values = raw.astype(np.float64)
    if blank is not None:
        values[raw == blank] = np.nan
    bscale = float(header.get("BSCALE", 1.0))
    bzero = float(header.get("BZERO", 0.0))
    if not math.isfinite(bscale) or not math.isfinite(bzero):
        raise ValueError("non-finite BSCALE/BZERO")
    values = values * bscale + bzero
    if naxis == 2:
        mono = values.reshape(height, width).astype(np.float32)
        rgb = np.repeat(mono[:, :, None], 3, axis=2)
    else:
        rgb = values.reshape(3, height, width).transpose(1, 2, 0).astype(np.float32)

    row_order = str(header.get("ROWORDER", "BOTTOM-UP")).strip().upper()
    if row_order == "BOTTOM-UP":
        rgb = rgb[::-1, :, :].copy()
    elif row_order != "TOP-DOWN":
        raise ValueError(f"unsupported ROWORDER: {row_order}")
    if np.isinf(rgb).any():
        raise ValueError("FITS scaling produced infinite pixel values")
    return rgb, header
