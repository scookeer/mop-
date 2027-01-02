# v68.0 Benchmark R31 validation

## Scope

R31 adds per-image bright elongated-structure morphology diagnostics to the offline Python benchmark. The metrics are intended for review of meteor/star-trail candidate images and are not a classifier or quality score.

## Added metrics

- Bright connected-component count above a robust background threshold.
- Count and pixel fraction of components meeting minimum elongation and major-axis extent gates.
- Longest detected elongated component major-axis extent.
- Axial orientation coherence (orientations are treated modulo 180 degrees).
- Up to 20 largest elongated components with area, elongation, extent and orientation.

The sequence CSV now exposes compact streak fields. JSON retains the detailed morphology object. Meteor and star-trail profiles remain diagnostic-only; no point-source FWHM ranking is applied.

## Validation

- `python -m unittest discover -s tools -p 'test_*.py' -v`: 59 tests passed.
- `python -m py_compile tools/*.py`: passed.
- `python -m json.tool benchmarks/datasets.json`: passed.
- Synthetic diagonal streak smoke test: detected elongated component, extent and orientation diagnostics.
- Uniform-field negative test: no elongated structures reported.

## Limits

These are single-image connected-component diagnostics. They do not establish meteor identity, temporal trail continuity, star-trail smoothness across frames, or absolute image quality. Thresholding can split faint trails or merge nearby structures. Real meteor/star-trail sequences and cross-software output comparisons remain outstanding. No Rust/Kotlin production engine code was changed; no Android build or device test was run.


# v68.0 Benchmark R32 validation

## Scope

R32 adds conservative adjacent-frame association for elongated bright structures in meteor/star-trail profiles. It is an offline diagnostic only.

## Added behavior

- Each elongated component now includes a centroid in image coordinates.
- Adjacent successfully analyzed frames are linked one-to-one using centroid distance and axial orientation gates.
- Links are labeled `stationary_or_registered` (at most 2 px displacement) or `moving_candidate`; per-link displacement and orientation delta are retained.
- JSON includes temporal settings, frame-order assumptions, links, counts, and explicit limitations. CSV retains per-frame component details as JSON.

## Validation

- `python -m unittest discover -s tools -p 'test_*.py' -v`: 61 tests passed.
- `python -m py_compile tools/*.py`: passed.
- `python -m json.tool benchmarks/datasets.json`: passed.
- Synthetic geometry test: adjacent components produce both stationary/registered and moving-candidate associations.
- Existing synthetic diagonal streak and uniform-background tests continue to pass.

## Limits

Input files are sorted lexicographically; filenames must encode capture order. Frames must share a common pixel grid. Camera motion can create false moving associations unless frames are registered first. Greedy centroid matching can fail with crowded, crossing, merged, split, or faint structures. These are geometric candidates, not meteor/aircraft/satellite classification or proof of physical continuity. No real sequence was downloaded or evaluated; no Siril/StarFans same-source comparison was run. No Rust/Kotlin production code changed; Android build and device validation were not run.


## R33 temporal registration

- Added adjacent-frame OpenCV phase correlation to estimate global translation.
- Moving-frame centroid coordinates are mapped into the previous frame coordinate system before temporal link distance is measured.
- Registration is accepted only with finite estimates, response >= 0.05, matching dimensions, sufficient common finite pixels, and shift <= 20% of the larger image dimension.
- Failed registration is reported and raw-coordinate association remains explicitly marked as unregistered.
- Translation only: no rotation, scale, parallax, rolling-shutter or local-distortion compensation.
- Synthetic tests cover a known +7/-5 px camera shift and the resulting stationary-object compensation.
- No real astronomical sequence or third-party application output was available in this pass.
