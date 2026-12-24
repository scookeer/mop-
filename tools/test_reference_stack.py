import unittest

import cv2
import numpy as np

from reference_stack import align_affine, align_star_catalog, align_translation, align_translation_masked, calibrate_light, evaluate_local_distortion_model, stack_frames


class ReferenceStackTests(unittest.TestCase):
    def test_phase_correlation_recovers_subpixel_translation(self):
        rng = np.random.default_rng(23)
        ref = np.zeros((256, 320), np.float32)
        for _ in range(80):
            x = int(rng.integers(15, 305)); y = int(rng.integers(15, 241))
            cv2.circle(ref, (x, y), int(rng.integers(1, 3)), float(rng.uniform(20, 150)), -1)
        ref += rng.normal(0, 0.5, ref.shape).astype(np.float32)
        shift = np.array([[1, 0, 2.35], [0, 1, -1.70]], dtype=np.float32)
        moving = cv2.warpAffine(ref, shift, (ref.shape[1], ref.shape[0]), flags=cv2.INTER_LINEAR,
                                borderMode=cv2.BORDER_REFLECT)
        aligned, (dx, dy), response = align_translation(ref, moving)
        self.assertAlmostEqual(dx, -2.35, delta=0.25)
        self.assertAlmostEqual(dy, 1.70, delta=0.25)
        self.assertGreater(response, 0.1)
        interior = np.s_[12:-12, 12:-12]
        before = float(np.mean((ref[interior] - moving[interior]) ** 2))
        after = float(np.mean((ref[interior] - aligned[interior]) ** 2))
        self.assertLess(after, before * 0.25)

    def test_masked_translation_recovers_shift_and_propagates_valid_footprint(self):
        rng = np.random.default_rng(91)
        ref = np.zeros((192, 224), np.float32)
        for _ in range(100):
            x = int(rng.integers(12, 212)); y = int(rng.integers(12, 180))
            cv2.circle(ref, (x, y), int(rng.integers(1, 3)), float(rng.uniform(15, 120)), -1)
        ref += rng.normal(0, 0.25, ref.shape).astype(np.float32)
        transform = np.array([[1, 0, 2.25], [0, 1, -1.5]], np.float32)
        moving = cv2.warpAffine(ref, transform, (224, 192), flags=cv2.INTER_LINEAR,
                                borderMode=cv2.BORDER_REFLECT)
        # Phase correlation has a small scene-dependent bias; compare the
        # masked result against the same clean-scene estimator as well.
        _, clean_shift, _ = align_translation(ref, moving)
        ref[30:48, 40:61] = np.nan
        moving[90:108, 130:151] = np.nan
        aligned, valid, (dx, dy), response = align_translation_masked(ref, moving)
        self.assertAlmostEqual(dx, clean_shift[0], delta=0.15)
        self.assertAlmostEqual(dy, clean_shift[1], delta=0.40)
        self.assertGreater(response, 0.05)
        self.assertFalse(valid[35, 45])
        self.assertFalse(valid[98, 140])
        self.assertTrue(np.isnan(aligned[35, 45]))
        self.assertTrue(np.isfinite(aligned[70, 70]))
        self.assertGreater(np.count_nonzero(valid), ref.size * 0.90)

    def test_masked_translation_rejects_insufficient_overlap(self):
        a = np.full((32, 32), np.nan, np.float32)
        b = np.full((32, 32), np.nan, np.float32)
        a[:4, :4] = 1.0
        b[:4, :4] = 1.0
        with self.assertRaises(ValueError):
            align_translation_masked(a, b)

    def test_star_catalog_recovers_similarity_transform_with_invalid_pixels(self):
        rng = np.random.default_rng(204)
        h, w = 320, 384
        ref = np.zeros((h, w), np.float32)
        for _ in range(150):
            x = int(rng.integers(24, w - 24)); y = int(rng.integers(24, h - 24))
            amp = float(rng.uniform(30, 220))
            sigma = float(rng.uniform(0.9, 1.8))
            yy, xx = np.mgrid[max(0, y-7):min(h, y+8), max(0, x-7):min(w, x+8)]
            ref[max(0, y-7):min(h, y+8), max(0, x-7):min(w, x+8)] += amp * np.exp(-((xx-x)**2 + (yy-y)**2)/(2*sigma*sigma))
        ref += rng.normal(4.0, 0.35, ref.shape).astype(np.float32)
        transform = cv2.getRotationMatrix2D((w/2, h/2), 0.85, 1.006)
        transform[:, 2] += np.array([2.4, -1.7], np.float32)
        moving = cv2.warpAffine(ref, transform, (w, h), flags=cv2.INTER_LINEAR,
                                borderMode=cv2.BORDER_CONSTANT, borderValue=4.0)
        # The matcher must not use these invalid pixels as star descriptors.
        ref[70:82, 90:103] = np.nan
        moving[190:205, 260:274] = np.nan
        aligned, valid, matrix, inlier_fraction, diagnostics = align_star_catalog(
            ref, moving, return_diagnostics=True)
        self.assertEqual(matrix.shape, (2, 3))
        self.assertGreater(inlier_fraction, 0.5)
        self.assertGreaterEqual(diagnostics["candidate_matches"], diagnostics["inlier_matches"])
        self.assertGreater(diagnostics["inlier_matches"], 20)
        self.assertLess(diagnostics["reprojection_error_px"]["median"], 0.75)
        self.assertLess(diagnostics["reprojection_error_px"]["p95"], 1.5)
        self.assertGreater(diagnostics["spatial_coverage"]["occupied_cells_4x4"], 6)
        self.assertIsNotNone(diagnostics["edge_reprojection_error_px"])
        self.assertGreater(np.count_nonzero(valid), ref.size * 0.70)
        self.assertFalse(valid[75, 95])
        self.assertTrue(np.isnan(aligned[75, 95]))
        # Similarity matrix scale/rotation should be close to the inverse warp.
        scale = float(np.sqrt(matrix[0, 0]**2 + matrix[1, 0]**2))
        self.assertAlmostEqual(scale, 1.0 / 1.006, delta=0.015)

    def test_local_distortion_model_detects_heldout_radial_residual(self):
        rng = np.random.default_rng(2601)
        h, w = 800, 1000
        src = np.column_stack((rng.uniform(30, w-30, 180), rng.uniform(30, h-30, 180)))
        x = (src[:, 0] - (w-1)/2) / (w/2)
        y = (src[:, 1] - (h-1)/2) / (h/2)
        r2 = x*x + y*y
        # Smooth radial field distortion, expressed as a small displacement.
        delta = np.column_stack((5.0*x*r2 + 1.2*x*y, 5.0*y*r2 - 0.8*x*y))
        dst = src + delta
        result = evaluate_local_distortion_model(src, dst, np.array([[1,0,0],[0,1,0]], np.float32), (h,w))
        self.assertTrue(result["recommended"], result)
        self.assertGreater(result["heldout_improvement_fraction"], 0.20)
        self.assertGreaterEqual(result["spatial_coverage_4x4"], 8)

    def test_local_distortion_model_rejects_unnecessary_warp(self):
        rng = np.random.default_rng(2602)
        h, w = 600, 800
        src = np.column_stack((rng.uniform(20, w-20, 160), rng.uniform(20, h-20, 160)))
        dst = src + rng.normal(0, 0.08, src.shape)
        result = evaluate_local_distortion_model(src, dst, np.array([[1,0,0],[0,1,0]], np.float32), (h,w))
        self.assertFalse(result["recommended"], result)
        self.assertEqual(result["reason"], "no_material_heldout_improvement")

    def test_local_distortion_model_requires_spatial_coverage(self):
        points = np.column_stack((np.linspace(10, 100, 40), np.linspace(10, 100, 40)))
        result = evaluate_local_distortion_model(points, points + 1, np.array([[1,0,0],[0,1,0]], np.float32), (1000,1000))
        self.assertFalse(result["recommended"])
        self.assertEqual(result["reason"], "insufficient_spatial_coverage")

    def test_star_catalog_rejects_unmatchable_frames(self):
        a = np.zeros((64, 64), np.float32)
        b = np.zeros_like(a)
        with self.assertRaises(ValueError):
            align_star_catalog(a, b)

    def test_affine_ecc_recovers_rotation_and_scale(self):
        rng = np.random.default_rng(4)
        ref = np.zeros((256, 320), np.float32)
        for _ in range(100):
            x = int(rng.integers(15, 305)); y = int(rng.integers(15, 241))
            cv2.circle(ref, (x, y), int(rng.integers(1, 3)), float(rng.uniform(20, 150)), -1)
        ref = cv2.GaussianBlur(ref, (0, 0), 0.8)
        transform = cv2.getRotationMatrix2D((160, 128), 1.2, 1.008)
        transform[:, 2] += np.array([2.2, -1.5], dtype=np.float32)
        moving = cv2.warpAffine(ref, transform, (320, 256), flags=cv2.INTER_LINEAR,
                                borderMode=cv2.BORDER_REFLECT)
        aligned, matrix, correlation = align_affine(ref, moving)
        self.assertEqual(matrix.shape, (2, 3))
        self.assertGreater(correlation, 0.95)
        interior = np.s_[20:-20, 20:-20]
        before = float(np.mean((ref[interior] - moving[interior]) ** 2))
        after = float(np.mean((ref[interior] - aligned[interior]) ** 2))
        self.assertLess(after, before * 0.05)

    def test_affine_ecc_rejects_invalid_inputs(self):
        with self.assertRaises(ValueError):
            align_affine(np.zeros((10, 10)), np.zeros((10, 10)))
        bad = np.zeros((32, 32), np.float32); bad[0, 0] = np.inf
        with self.assertRaises(ValueError):
            align_affine(bad, np.zeros_like(bad))

    def test_sigma_clip_rejects_single_frame_hot_pixel(self):
        frames = [np.full((32, 32), 100.0, np.float32) for _ in range(7)]
        frames[3][12, 15] = 5000.0
        mean = stack_frames(frames, "mean")
        clipped = stack_frames(frames, "sigma_clip")
        self.assertGreater(mean[12, 15], 700.0)
        self.assertAlmostEqual(float(clipped[12, 15]), 100.0, delta=1e-3)

    def test_max_stack_preserves_single_frame_meteor_signal(self):
        frames = [np.zeros((64, 64), np.float32) for _ in range(5)]
        frames[2][20:45, 31] = 80.0
        mean = stack_frames(frames, "mean")
        maximum = stack_frames(frames, "max")
        self.assertAlmostEqual(float(mean[30, 31]), 16.0, delta=1e-5)
        self.assertAlmostEqual(float(maximum[30, 31]), 80.0, delta=1e-5)

    def test_mean_stack_reduces_independent_noise(self):
        rng = np.random.default_rng(31)
        frames = [rng.normal(100.0, 8.0, (128, 128)).astype(np.float32) for _ in range(16)]
        result = stack_frames(frames, "mean")
        self.assertLess(float(np.std(result)), 8.0 / 3.0)

    def test_dark_flat_calibration_removes_vignette_and_dark_offset(self):
        h, w = 40, 50
        yy, xx = np.mgrid[:h, :w]
        flat = 0.6 + 0.4 * np.exp(-((xx - 24.5) ** 2 + (yy - 19.5) ** 2) / 1200.0)
        dark = np.full((h, w), 12.0, np.float32)
        truth = np.full((h, w), 240.0, np.float32)
        light = truth * flat + dark
        corrected = calibrate_light(light, dark, flat)
        np.testing.assert_allclose(corrected, truth * float(np.median(flat)), rtol=1e-5, atol=1e-3)

    def test_calibration_rejects_bad_flat_and_shape(self):
        with self.assertRaises(ValueError):
            calibrate_light(np.ones((10, 10)), np.ones((10, 10)), np.zeros((10, 10)))
        with self.assertRaises(ValueError):
            calibrate_light(np.ones((10, 10)), np.ones((9, 10)), np.ones((10, 10)))

    def test_rejects_mismatched_frames(self):
        with self.assertRaises(ValueError):
            stack_frames([np.zeros((10, 10)), np.zeros((9, 10))])

    def test_masked_mean_ignores_invalid_samples_and_preserves_empty_pixels(self):
        a = np.array([[10, 20], [np.nan, np.inf]], np.float32)
        b = np.array([[30, np.nan], [np.nan, 40]], np.float32)
        got = stack_frames([a, b], "mean")
        np.testing.assert_allclose(got[0, 0], 20.0)
        np.testing.assert_allclose(got[0, 1], 20.0)
        self.assertTrue(np.isnan(got[1, 0]))
        np.testing.assert_allclose(got[1, 1], 40.0)

    def test_masked_median_max_and_sigma_clip(self):
        a = np.array([[10, 10, 10]], np.float32)
        b = np.array([[12, np.nan, 12]], np.float32)
        c = np.array([[11, 20, np.inf]], np.float32)
        np.testing.assert_allclose(stack_frames([a, b, c], "median"), [[11, 15, 11]])
        np.testing.assert_allclose(stack_frames([a, b, c], "max"), [[12, 20, 12]])
        clipped = stack_frames([a, b, c], "sigma_clip", sigma=2.0)
        self.assertTrue(np.isfinite(clipped[0, 0]))
        self.assertFalse(np.isnan(clipped[0, 2]))

    def test_calibration_preserves_invalid_pixel_mask(self):
        light = np.full((3, 3), 100.0, np.float32)
        dark = np.full((3, 3), 10.0, np.float32)
        flat = np.full((3, 3), 2.0, np.float32)
        light[0, 0] = np.nan
        dark[1, 1] = np.inf
        corrected = calibrate_light(light, dark, flat)
        self.assertTrue(np.isnan(corrected[0, 0]))
        self.assertTrue(np.isnan(corrected[1, 1]))
        self.assertAlmostEqual(float(corrected[2, 2]), 90.0)


if __name__ == "__main__":
    unittest.main()
