# Reference stack harness

`tools/reference_stack.py` provides deterministic reference algorithms for benchmark work. It is **not** the StarStack production engine and does not claim equivalence to PixInsight/Siril/Sequator/StarFans.

Supported reference operations on same-shape, linear frames:

- `align_translation` / `--align-to-first translation`: subpixel phase correlation for fully finite translation-only inputs.
- `align_translation_masked` / `--align-to-first translation_masked`: phase correlation with invalid-pixel prefill for estimation, then conservative validity-footprint propagation during resampling. It supports FITS BLANK/NaN/Inf masks but only models translation.
- `align_affine` / `--align-to-first affine`: OpenCV ECC affine registration for fully finite inputs, covering translation, rotation, scale and shear. It does not correct lens distortion, field curvature, rolling-shutter deformation or local perspective changes; low-texture / heavily clouded frames may fail to converge.
- `mean`: arithmetic mean, a noise-reduction baseline; ignores per-pixel NaN/Inf samples.
- `median`: robust central estimator; ignores per-pixel NaN/Inf samples.
- `sigma_clip`: per-pixel median/MAD rejection; ignores invalid samples. Useful for transient hot-pixel experiments; not a complete Winsorized Sigma Clipping implementation.
- `max`: maximum projection for star-trail and single-frame transient retention experiments; ignores invalid samples.

The command-line stack path preserves FITS invalid samples. Pixels with no valid contributors remain NaN in the output. Translation/affine registration still requires fully finite inputs: masked geometric resampling is deliberately rejected rather than silently filling invalid areas and corrupting the mask. Calibration preserves invalid pixels and computes the master-flat normalization from finite flat samples.
- `calibrate_light`: subtracts an already bias-subtracted/exposure-matched master dark, then divides by an already bias/dark-flat-corrected normalized master flat. The pre-corrected master contract is explicit to avoid double subtraction; any pixel invalid in light, dark or flat remains invalid in the result.

Example:

```bash
python tools/reference_stack.py --input frame01.fits frame02.fits frame03.fits \
  --align-to-first translation_masked --method sigma_clip --output reference_sigma_clip.tif
python tools/astro_benchmark.py reference_sigma_clip.tif --json reference_metrics.json
```

Use linear, same-size, same-crop inputs. For RAW/JPEG comparisons, record camera, white balance, demosaic, transfer curve, exposure and bit depth. Do not compare nonlinear JPEG output metrics directly with linear FITS/RAW values.

## Tests

From repository root:

```bash
python -m unittest discover -s tools -p 'test_*.py' -v
```

Synthetic tests verify subpixel translation and affine rotation/scale recovery, hot-pixel rejection, maximum-projection transient retention, noise reduction, dark/flat correction and invalid-input guards. They validate the benchmark harness only, not the Rust production engine.

## FITS reader oracle (not production import)

`tools/fits_reference.py` is a strict Python reference reader for validating a
future native FITS importer. It supports primary-HDU 2-D mono images and 3-D
planar RGB cubes (`NAXIS3=3`), `BITPIX` 8/16/32/64/-32/-64, `BSCALE`/`BZERO`,
integer `BLANK`, and `ROWORDER` top-down/bottom-up. It returns linear float32
HWC RGB and does not apply display stretching. Missing `ROWORDER` uses the
standard FITS bottom-up display convention.

This parser is currently a test oracle only. It is not connected to Android's
picker, `FrameIo`, the JNI task protocol, or Rust `LinearSource`; StarStack
production FITS input remains unsupported. In particular, BLANK pixels become
NaN in the oracle and the production engine still needs an explicit invalid-
pixel policy before it can safely accept such files.

## Invalid-pixel-aware image metrics

`tools/astro_benchmark.py` preserves integer FITS `BLANK` and floating NaN/Inf as invalid samples during analysis. Background percentiles, tile medians, robust noise, peak fraction, and star candidates are computed from valid pixels only. Invalid samples are filled with the measured background only in the temporary morphology image used to locate local maxima; any candidate whose 9x9 FWHM measurement patch intersects an invalid sample is excluded. Reports include `invalid_pixel_count` and `invalid_pixel_fraction` so comparisons cannot hide different invalid-data coverage.

The analyzer remains a relative screening tool. Its star candidate count is not a calibrated source catalogue, and its FWHM estimate is not a substitute for a dedicated PSF fit. Compare identical crops, linearization, channel handling, and masks.
