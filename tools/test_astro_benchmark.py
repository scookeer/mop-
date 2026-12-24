import tempfile
import unittest
from pathlib import Path

import numpy as np
from PIL import Image

from astro_benchmark import analyze, read_fits


def write_fits(path: Path, data: np.ndarray, bitpix: int = -32) -> None:
    h, w = data.shape
    cards = [
        "SIMPLE  =                    T",
        f"BITPIX  = {bitpix:>20}",
        "NAXIS   =                    2",
        f"NAXIS1  = {w:>20}",
        f"NAXIS2  = {h:>20}",
        "END",
    ]
    header = "".join(c.ljust(80) for c in cards).encode("ascii")
    header += b" " * ((2880 - len(header) % 2880) % 2880)
    dtype = {16: ">i2", -32: ">f4"}[bitpix]
    payload = np.asarray(data, dtype=dtype).tobytes(order="C")
    payload += b"\0" * ((2880 - len(payload) % 2880) % 2880)
    path.write_bytes(header + payload)


def write_fits_cube(path: Path, data: np.ndarray) -> None:
    channels, h, w = data.shape
    cards = [
        "SIMPLE  =                    T",
        "BITPIX  =                  -32",
        "NAXIS   =                    3",
        f"NAXIS1  = {w:>20}",
        f"NAXIS2  = {h:>20}",
        f"NAXIS3  = {channels:>20}",
        "END",
    ]
    header = "".join(c.ljust(80) for c in cards).encode("ascii")
    header += b" " * ((2880 - len(header) % 2880) % 2880)
    payload = np.asarray(data, dtype=">f4").tobytes(order="C")
    payload += b"\0" * ((2880 - len(payload) % 2880) % 2880)
    path.write_bytes(header + payload)


class AstroBenchmarkTests(unittest.TestCase):
    def test_fits_float_round_trip(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "tiny.fits"
            src = np.arange(20 * 24, dtype=np.float32).reshape(20, 24)
            write_fits(p, src)
            got = read_fits(p)
            np.testing.assert_allclose(got, src)

    def test_rgb_fits_cube_is_read_as_interleaved_rgb(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "rgb.fits"
            src = np.stack([np.full((20, 24), 1.0, np.float32),
                            np.full((20, 24), 2.0, np.float32),
                            np.full((20, 24), 3.0, np.float32)])
            write_fits_cube(p, src)
            got = read_fits(p)
            self.assertEqual(got.shape, (20, 24, 3))
            np.testing.assert_allclose(got[0, 0], [1.0, 2.0, 3.0])

    def test_fits_rejects_truncated_payload(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "short.fits"
            write_fits(p, np.ones((20, 24), np.float32))
            p.write_bytes(p.read_bytes()[:-2880])
            with self.assertRaises(ValueError):
                read_fits(p)


    def test_integer_fits_blank_is_preserved_as_nan(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "blank.fits"
            data = np.full((20, 24), 120, dtype=np.int16)
            data[4, 7] = -999
            cards = [
                "SIMPLE  =                    T",
                f"BITPIX  = {16:>20}",
                "NAXIS   =                    2",
                f"NAXIS1  = {24:>20}",
                f"NAXIS2  = {20:>20}",
                f"BLANK   = {-999:>20}",
                "END",
            ]
            header = "".join(c.ljust(80) for c in cards).encode("ascii")
            header += b" " * ((2880 - len(header) % 2880) % 2880)
            payload = data.astype(">i2").tobytes()
            payload += b"\0" * ((2880 - len(payload) % 2880) % 2880)
            p.write_bytes(header + payload)
            got = read_fits(p)
            self.assertTrue(np.isnan(got[4, 7]))
            self.assertEqual(float(got[0, 0]), 120.0)

    def test_analyzer_reports_invalid_fits_pixels_without_counting_them_as_black(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "invalid.fits"
            rng = np.random.default_rng(3)
            src = (100.0 + rng.normal(0, 2.0, (64, 80))).astype(np.float32)
            src[10, 11] = np.nan
            src[20, 21] = np.inf
            write_fits(p, src)
            metrics = analyze(p)
            self.assertEqual(metrics["invalid_pixel_count"], 2)
            self.assertAlmostEqual(metrics["invalid_pixel_fraction"], 2 / (64 * 80))
            self.assertGreater(metrics["background_median"], 90.0)

    def test_star_metrics_find_synthetic_sources(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "stars.png"
            rng = np.random.default_rng(17)
            h, w = 256, 320
            yy, xx = np.mgrid[:h, :w]
            img = 100.0 + rng.normal(0, 2.0, (h, w))
            for x, y, amp in [(40, 40, 90), (100, 80, 120), (180, 140, 160), (260, 210, 130), (70, 200, 110), (220, 50, 150), (145, 225, 100), (290, 100, 140)]:
                img += amp * np.exp(-((xx - x) ** 2 + (yy - y) ** 2) / (2 * 1.2 ** 2))
            norm = np.clip((img - img.min()) / (img.max() - img.min()) * 255, 0, 255).astype(np.uint8)
            Image.fromarray(norm).save(p)
            m = analyze(p)
            self.assertGreaterEqual(m["star_candidates"], 8)
            self.assertIsNotNone(m["star_fwhm_median_px"])
            self.assertIsNotNone(m["star_ellipticity_median"])
            self.assertGreaterEqual(m["star_ellipticity_median"], 0.0)
            self.assertLess(m["star_ellipticity_median"], 0.5)
            self.assertGreater(m["noise_mad_sigma"], 0)
            self.assertGreaterEqual(m["star_candidates"], 8)

    def test_streak_morphology_detects_long_elongated_structure(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "meteor.png"
            rng = np.random.default_rng(41)
            image = 40.0 + rng.normal(0, 1.0, (128, 192))
            # A narrow, bright diagonal streak with a few point sources nearby.
            for offset in range(-1, 2):
                for x in range(35, 151):
                    y = int(0.42 * x + 18) + offset
                    if 0 <= y < image.shape[0]:
                        image[y, x] += 90.0
            yy, xx = np.mgrid[:128, :192]
            image += 55.0 * np.exp(-((xx - 24) ** 2 + (yy - 100) ** 2) / 2.0)
            image += 55.0 * np.exp(-((xx - 170) ** 2 + (yy - 22) ** 2) / 2.0)
            scaled = np.clip((image - image.min()) / (image.max() - image.min()) * 255, 0, 255).astype(np.uint8)
            Image.fromarray(scaled).save(p)
            metrics = analyze(p)["streak_morphology"]
            self.assertGreaterEqual(metrics["elongated_component_count"], 1)
            self.assertGreater(metrics["elongated_bright_pixel_fraction"], 0.001)
            self.assertIsNotNone(metrics["longest_major_axis_extent_px"])
            self.assertGreater(metrics["longest_major_axis_extent_px"], 30.0)
            self.assertIsNotNone(metrics["orientation_coherence_axial"])
            component = metrics["largest_elongated_components"][0]
            self.assertIn("centroid_x_px", component)
            self.assertIn("centroid_y_px", component)

    def test_uniform_image_has_empty_streak_morphology(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "uniform.png"
            Image.fromarray(np.full((64, 64), 80, dtype=np.uint8)).save(p)
            metrics = analyze(p)["streak_morphology"]
            self.assertEqual(metrics["elongated_component_count"], 0)
            self.assertEqual(metrics["elongated_bright_pixel_fraction"], 0.0)
            self.assertIsNone(metrics["orientation_coherence_axial"])

    def test_uniform_image_has_no_detected_stars(self):
        with tempfile.TemporaryDirectory() as td:
            p = Path(td) / "flat.png"
            Image.fromarray(np.full((64, 64), 80, dtype=np.uint8)).save(p)
            m = analyze(p)
            self.assertEqual(m["star_candidates"], 0)
            self.assertIsNone(m["star_fwhm_median_px"])


if __name__ == "__main__":
    unittest.main()
