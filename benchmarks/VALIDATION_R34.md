# v68.0 Benchmark R34 validation - StarStack Lab

## Scope

R34 adds a unified offline Python Lab entry point. It orchestrates the existing R33 image diagnostics, dataset hashing, sequence-quality analysis and strict same-source output comparison. It creates workspace structure, source inventory, a SHA-256-pinned schema-v2 comparison manifest, JSON/CSV diagnostics and a static HTML report.

## Validation performed

- `python -m py_compile tools/*.py`: passed.
- `python -m unittest discover -s tools -p 'test_*.py' -v`: 66 tests passed.
- New Lab tests cover workspace initialization, source inventory and manifest hash pinning, analysis JSON/CSV output, HTML rendering, and empty-source rejection.
- Existing regression tests continue to cover FITS invalid-pixel handling, image diagnostics, sequence scoring, temporal streak association, translation compensation, affine registration, reference stacking and same-source hash validation.
- Runtime dependency check: NumPy, Pillow, tifffile and OpenCV available in the validation environment. `rawpy` is optional and was not installed; camera RAW decoding requires installing it separately.

## Limits

- This is an offline Python benchmark utility, not an Android app feature and not a Rust/Kotlin production-engine change.
- No real astronomical dataset was downloaded or processed in this pass. No Siril, StarFans or other desktop application was run here.
- Same-source comparison is only valid when the exact source-frame set, geometry, crop and output transfer characteristics are controlled and recorded.
- Quality metrics are diagnostic indicators, not a universal ranking. Star-trail and meteor candidate geometry does not establish physical object identity.
- Source data are not bundled. Users must observe each dataset's license and attribution requirements.
