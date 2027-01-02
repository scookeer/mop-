import json
import tempfile
import unittest
from pathlib import Path

import numpy as np
from PIL import Image

from sequence_quality import (analyze_temporal_streaks, build_report, discover_inputs,
                               estimate_pairwise_translation, score_sequence, write_csv)


class SequenceQualityTests(unittest.TestCase):
    def _make_frame(self, path: Path, sigma: float, noise: float, seed: int) -> None:
        rng = np.random.default_rng(seed)
        h, w = 96, 112
        yy, xx = np.mgrid[:h, :w]
        image = 80.0 + rng.normal(0, noise, (h, w))
        for x, y in [(20, 20), (50, 30), (82, 65), (35, 76), (94, 18), (64, 48)]:
            image += 120 * np.exp(-((xx-x)**2 + (yy-y)**2) / (2*sigma**2))
        image = np.clip((image - image.min()) / (image.max() - image.min()) * 255, 0, 255).astype(np.uint8)
        Image.fromarray(image).save(path)

    def test_directory_discovery_is_recursive_unique_and_deterministic(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "sub").mkdir()
            (root / "a.jpg").write_bytes(b"a")
            (root / "sub" / "b.png").write_bytes(b"b")
            (root / "skip.txt").write_text("x")
            got = discover_inputs([root, root / "a.jpg"])
            self.assertEqual([p.name for p in got], ["a.jpg", "b.png"])

    def test_report_hashes_every_frame_and_scores_relative_sequence(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._make_frame(root / "sharp.png", 1.0, 1.2, 1)
            self._make_frame(root / "medium.png", 1.8, 2.0, 2)
            self._make_frame(root / "soft.png", 3.0, 3.0, 3)
            report = build_report([root], "deep-sky")
            self.assertEqual(report["input_file_count"], 3)
            self.assertEqual(report["analyzed_file_count"], 3)
            self.assertTrue(all(len(f["sha256"]) == 64 for f in report["frames"]))
            self.assertTrue(all("streak_morphology" in f for f in report["frames"]))
            self.assertTrue(all("streak_elongated_component_count" in f for f in report["frames"]))
            self.assertTrue(all(f["quality_score"] is not None for f in report["frames"]))
            self.assertEqual(sorted(f["quality_rank"] for f in report["frames"]), [1, 2, 3])
            self.assertTrue(any(f["review_flag"] == "review_bottom_quintile" for f in report["frames"]))

    def test_streak_profiles_do_not_apply_point_source_quality_score(self):
        frames = [{"analysis_status": "ok", "star_fwhm_median_px": 2.0, "star_ellipticity_median": 0.1,
                   "noise_mad_sigma": 1.0, "background_tile_std": 1.0} for _ in range(4)]
        score_sequence(frames, "meteor")
        self.assertTrue(all(f["quality_score"] is None for f in frames))
        self.assertTrue(all(f["review_flag"] == "not_scored" for f in frames))

    def test_temporal_streak_linking_separates_stationary_and_moving_candidates(self):
        def frame(name, x, y, angle=30.0):
            return {"name": name, "analysis_status": "ok", "streak_morphology": {
                "largest_elongated_components": [{"centroid_x_px": x, "centroid_y_px": y,
                    "orientation_deg": angle, "major_axis_extent_px": 40.0}]}}
        report = analyze_temporal_streaks([frame("001.png", 20, 20),
                                           frame("002.png", 21, 20),
                                           frame("003.png", 30, 24)])
        self.assertEqual(report["candidate_link_count"], 2)
        self.assertEqual(report["stationary_or_registered_link_count"], 1)
        self.assertEqual(report["moving_candidate_link_count"], 1)
        self.assertIn("Candidate associations only", report["warning"])

    def test_phase_correlation_estimates_camera_translation(self):
        import cv2
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            rng = np.random.default_rng(123)
            base = rng.normal(100, 8, (128, 160)).astype(np.float32)
            for x, y in [(20, 20), (50, 30), (82, 65), (35, 76), (94, 18), (120, 90)]:
                cv2.circle(base, (x, y), 2, 240, -1)
            matrix = np.float32([[1, 0, 7], [0, 1, -5]])
            moved = cv2.warpAffine(base, matrix, (160, 128), borderMode=cv2.BORDER_REFLECT)
            a, b = root / "a.png", root / "b.png"
            Image.fromarray(np.clip(base, 0, 255).astype(np.uint8)).save(a)
            Image.fromarray(np.clip(moved, 0, 255).astype(np.uint8)).save(b)
            result = estimate_pairwise_translation(a, b)
            self.assertEqual(result["status"], "ok", result)
            self.assertAlmostEqual(result["dx_to_subtract_px"], 7.0, delta=1.0)
            self.assertAlmostEqual(result["dy_to_subtract_px"], -5.0, delta=1.0)

    def test_temporal_linking_uses_registration_to_remove_camera_shift(self):
        def frame(name, x, y, registration=None):
            result = {"name": name, "analysis_status": "ok", "streak_morphology": {
                "largest_elongated_components": [{"centroid_x_px": x, "centroid_y_px": y,
                    "orientation_deg": 30.0, "major_axis_extent_px": 40.0}]}}
            if registration is not None:
                result["registration_to_previous"] = registration
            return result
        report = analyze_temporal_streaks([
            frame("001.png", 20, 20, {"status": "reference_frame"}),
            frame("002.png", 27, 15, {"status": "ok", "dx_to_subtract_px": 7.0,
                                      "dy_to_subtract_px": -5.0, "response": 0.9}),
        ])
        self.assertEqual(report["candidate_link_count"], 1)
        self.assertEqual(report["stationary_or_registered_link_count"], 1)
        self.assertTrue(report["links"][0]["registration_applied"])

    def test_temporal_analysis_is_attached_only_to_streak_profiles(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._make_frame(root / "001.png", 1.2, 1.5, 10)
            self._make_frame(root / "002.png", 1.2, 1.5, 11)
            report = build_report([root], "meteor")
            self.assertIsNotNone(report["temporal_streak_analysis"])
            self.assertFalse(report["temporal_streak_analysis"]["requires_common_pixel_grid"])

    def test_insufficient_sequence_is_not_scored(self):
        frames = [{"analysis_status": "ok", "noise_mad_sigma": 1.0,
                   "star_fwhm_median_px": 2.0, "star_ellipticity_median": 0.1, "background_tile_std": 1.0} for _ in range(2)]
        score_sequence(frames, "deep-sky")
        self.assertTrue(all(f["quality_score"] is None for f in frames))
        self.assertTrue(all(f["review_flag"] == "insufficient_sequence_for_relative_score" for f in frames))

    def test_failed_frame_is_kept_in_report_and_csv(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._make_frame(root / "good.png", 1.2, 1.5, 4)
            (root / "bad.fits").write_bytes(b"not a fits file")
            report = build_report([root], "diagnostic-only")
            self.assertEqual(report["input_file_count"], 2)
            self.assertEqual(report["failed_file_count"], 1)
            self.assertTrue(any(f["analysis_status"] == "error" for f in report["frames"]))
            csv_path = root / "out" / "report.csv"
            write_csv(report, csv_path)
            self.assertTrue(csv_path.is_file())
            self.assertIn("bad.fits", csv_path.read_text(encoding="utf-8-sig"))


if __name__ == "__main__":
    unittest.main()
