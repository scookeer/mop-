"""Static contract checks for the Android -> JNI -> Rust FITS route.

These tests verify source wiring only; they do not replace Android/Rust builds
or device-level FITS stacking tests.
"""
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]


class FitsAndroidContractTests(unittest.TestCase):
    def read(self, rel):
        return (ROOT / rel).read_text(encoding="utf-8")

    def test_main_picker_exposes_fits_mime_types(self):
        text = self.read("android-app/src/main/kotlin/com/muse/starfieldstacker/MainActivity.kt")
        start = text.index("private fun pickImages()")
        end = text.index("private fun pickPanoImages()", start)
        picker = text[start:end]
        self.assertIn('intent.type = "*/*"', picker)
        for mime in ("image/fits", "application/fits", "application/x-fits"):
            self.assertIn(mime, picker)

    def test_uri_name_and_mime_drive_native_frame_kind(self):
        text = self.read("android-app/src/main/kotlin/com/muse/starfieldstacker/StackViewModel.kt")
        self.assertIn('substringAfterLast(\'.\', "")', text)
        self.assertIn('app.contentResolver.getType(uri)', text)
        self.assertIn('NativeEngine.probe(wd, srcFiles, sourceKinds)', text)

    def test_fits_source_detection_falls_back_to_primary_hdu_signature(self):
        text = self.read("android-app/src/main/kotlin/com/muse/starfieldstacker/StackViewModel.kt")
        self.assertIn("private fun isFitsSource(uri: Uri, stagedFile: File)", text)
        self.assertIn('String(header, 0, 8, Charsets.US_ASCII)', text)
        self.assertIn('key == "SIMPLE  "', text)
        self.assertIn("sorted.mapIndexed { index, uri ->", text)
        self.assertIn("isFitsSource(uri, srcFiles[index])", text)

    def test_probe_protocol_preserves_explicit_fits_kind(self):
        text = self.read("android-app/src/main/kotlin/com/muse/starfieldstacker/NativeEngine.kt")
        self.assertIn('fun probe(workDir: File, files: List<File>, kinds: List<String> = emptyList())', text)
        self.assertIn('append("frame=").append(kind)', text)

    def test_rust_probe_uses_stream_metadata(self):
        text = self.read("rust/src/job.rs")
        self.assertIn('if kind == "fits"', text)
        self.assertIn('crate::fits::FitsStream::open(Path::new(path))', text)


    def test_fits_reader_rejects_malformed_blank_and_total_rgb_overflow(self):
        text = self.read("rust/src/fits.rs")
        self.assertIn("fn blank_value(", text)
        self.assertIn('map_err(|_| "FITS BLANK 无效"', text)
        self.assertIn("total_pixels", text)
        self.assertIn("planes as u64", text)

    def test_fits_stream_keeps_blank_mask_in_linear_source(self):
        source = self.read("rust/src/linear/sources.rs")
        self.assertIn("impl LinearSource for FitsLinSource", source)
        self.assertIn("fn read_band_with_mask", source)
        self.assertIn("read_band_planes(y0 as usize, y1 as usize", source)
        self.assertIn("valid[..n]", source)

    def test_fits_linear_source_reads_directly_into_planar_buffers(self):
        fits = self.read("rust/src/fits.rs")
        source = self.read("rust/src/linear/sources.rs")
        self.assertIn("pub fn read_band_planes(", fits)
        self.assertIn("read_band_planes(y0 as usize, y1 as usize", source)
        self.assertNotIn("let mut rgb = vec![[0.0f32; 3]; n];", source[source.index("impl LinearSource for FitsLinSource"):source.index("/// 混合帧源")])
        self.assertIn("planar_band_reader_matches_interleaved_reader_for_rgb_and_mask", fits)
        self.assertIn("planar_band_reader_rejects_short_output_planes", fits)

    def test_full_and_stream_fits_paths_normalize_nonfinite_rgb_pixels(self):
        text = self.read("rust/src/fits.rs")
        self.assertIn("Floating FITS may legitimately contain NaN/Inf samples", text)
        self.assertIn("if valid[idx]==0", text)
        self.assertIn("out_r[idx]=f32::NAN; out_g[idx]=f32::NAN; out_b[idx]=f32::NAN;", text)
        self.assertIn("full_and_stream_readers_agree_on_float_nonfinite_pixels", text)
        self.assertIn("rgb_pixel_is_invalid_when_any_plane_is_nonfinite", text)

    def test_stack_dispatch_is_homogeneous_fits_only(self):
        text = self.read("android-app/src/main/kotlin/com/muse/starfieldstacker/StackViewModel.kt")
        self.assertIn('if (fitsCount > 0 && fitsCount < n)', text)
        self.assertIn('if (fitsCount == n)', text)
        self.assertIn('FrameRef("fits", srcFiles[i])', text)
        self.assertIn('FITS 输入暂不支持暗场、偏置场和平场校准', text)


if __name__ == "__main__":
    unittest.main()
