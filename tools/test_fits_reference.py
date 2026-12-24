import tempfile
import unittest
from pathlib import Path

import numpy as np

from fits_reference import read_fits_primary


def write_fits(path, data, bitpix, extra=None):
    extra = extra or {}
    h, w = data.shape[-2:]
    cards = ["SIMPLE  =                    T", f"BITPIX  = {bitpix:20d}"]
    naxis = 3 if data.ndim == 3 else 2
    cards.append(f"NAXIS   = {naxis:20d}")
    cards.extend([f"NAXIS1  = {w:20d}", f"NAXIS2  = {h:20d}"])
    if naxis == 3:
        cards.append(f"NAXIS3  = {data.shape[0]:20d}")
    for key, value in extra.items():
        if isinstance(value, str):
            val = "'" + value + "'"
        elif isinstance(value, float):
            val = f"{value:.12E}"
        else:
            val = str(value)
        cards.append(f"{key:<8}= {val:>20}")
    cards.append("END")
    header = "".join(c.ljust(80)[:80] for c in cards).encode("ascii")
    header += b" " * ((2880 - len(header) % 2880) % 2880)
    path.write_bytes(header + data.tobytes(order="C"))


class FitsReferenceTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def test_signed_16bit_bscale_bzero_and_bottom_up(self):
        raw = np.array([[0, 1], [2, 3]], dtype=">i2")
        p = self.root / "scaled.fits"
        write_fits(p, raw, 16, {"BSCALE": 2.0, "BZERO": 10.0})
        rgb, hdr = read_fits_primary(p)
        np.testing.assert_array_equal(rgb[:, :, 0], [[14, 16], [10, 12]])
        self.assertEqual(hdr["BITPIX"], 16)

    def test_float32_top_down_and_grayscale_expansion(self):
        raw = np.array([[0.25, 0.5], [1.0, 2.0]], dtype=">f4")
        p = self.root / "float.fits"
        write_fits(p, raw, -32, {"ROWORDER": "TOP-DOWN"})
        rgb, _ = read_fits_primary(p)
        self.assertEqual(rgb.shape, (2, 2, 3))
        np.testing.assert_array_equal(rgb[:, :, 0], raw.astype(np.float32))
        np.testing.assert_array_equal(rgb[:, :, 0], rgb[:, :, 2])

    def test_planar_rgb_cube(self):
        raw = np.array([[[1, 2]], [[3, 4]], [[5, 6]]], dtype=">i2")
        p = self.root / "rgb.fits"
        write_fits(p, raw, 16, {"ROWORDER": "TOP-DOWN"})
        rgb, _ = read_fits_primary(p)
        np.testing.assert_array_equal(rgb[0], [[1, 3, 5], [2, 4, 6]])

    def test_blank_pixels_become_nan(self):
        raw = np.array([[1, -99], [3, 4]], dtype=">i2")
        p = self.root / "blank.fits"
        write_fits(p, raw, 16, {"BLANK": -99, "ROWORDER": "TOP-DOWN"})
        rgb, _ = read_fits_primary(p)
        self.assertTrue(np.isnan(rgb[0, 1, 0]))

    def test_truncated_data_rejected(self):
        p = self.root / "truncated.fits"
        write_fits(p, np.ones((2, 2), dtype=">i2"), 16)
        p.write_bytes(p.read_bytes()[:-2])
        with self.assertRaisesRegex(ValueError, "truncated"):
            read_fits_primary(p)

    def test_unsupported_axes_rejected(self):
        p = self.root / "bad.fits"
        write_fits(p, np.ones((2, 2), dtype=">i2"), 16, {"ROWORDER": "SIDEWAYS"})
        with self.assertRaisesRegex(ValueError, "ROWORDER"):
            read_fits_primary(p)


if __name__ == "__main__":
    unittest.main()
