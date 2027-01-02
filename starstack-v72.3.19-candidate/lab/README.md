# StarStack Lab (offline Python benchmark)

StarStack Lab is a local research and quality-assurance workspace built on the benchmark tools in `tools/`. It is separate from the Android production app. It does not change the Rust/Kotlin runtime and does not automatically download or redistribute astrophotography images.

## Quick start

```bash
python -m pip install -r tools/requirements-astro-benchmark.txt
# Optional for camera RAW decoding:
python -m pip install rawpy

python tools/starstack_lab.py doctor
python tools/starstack_lab.py init ./starstack-lab --dataset-id my-session \
  --category widefield --profile widefield \
  --source-url 'https://example.org/dataset' \
  --license-note 'Record the exact license and attribution requirements here.'
```

Copy the original source frames into `./starstack-lab/datasets/my-session/source/`, preserving the original files. Then run:

```bash
python tools/starstack_lab.py inventory ./starstack-lab/datasets/my-session
python tools/starstack_lab.py analyze ./starstack-lab/datasets/my-session
```

The inventory records relative paths, sizes and SHA-256 hashes. Analysis produces JSON and CSV under `reports/my-session/`. Source images are not copied into reports.

## Same-source software comparison

1. Process the exact same source-frame set in StarStack and the desktop reference software.
2. Save native, linear outputs with the same crop, dimensions and orientation into `software-outputs/`.
3. Copy `compare-manifest.template.json`, fill in the exact SHA-256 of every source frame and the list of hashes actually consumed by each application. Use the schema-v2 format so local source files are re-hashed and verified.
4. Run:

```bash
python tools/starstack_lab.py compare ./starstack-lab/datasets/my-session/compare-manifest.json \
  --json ./starstack-lab/reports/my-session/software-comparison.json
python tools/starstack_lab.py html \
  ./starstack-lab/reports/my-session/sequence-analysis.json \
  ./starstack-lab/reports/my-session/software-comparison.json \
  --output ./starstack-lab/reports/my-session/index.html
```

The first output in the comparison manifest is the explicit reference. The comparison reports similarity/residuals and per-image diagnostics, not a universal winner. Do not compare nonlinear display-rendered outputs as if they were calibrated linear data.

## Profiles

- `deep-sky`: relative frame-quality ranking using point-source and background indicators.
- `widefield`: relative star shape, noise and background indicators.
- `meteor` and `star-trails`: morphology and adjacent-frame candidate diagnostics; no point-source score and no physical-object classifier.
- `diagnostic-only`: metrics without relative sequence ranking.

No frame is automatically deleted or excluded. Always inspect source frames and native outputs.

## Supported inputs

FITS primary images (2-D / supported 3-D), TIFF, common raster formats and camera RAW extensions supported by `rawpy`/LibRaw. FITS extensions and instrument-specific HDUs beyond the implemented reader may require Astropy or a dedicated reader. RAW decoding is optional and depends on LibRaw camera support.

## Current validation boundaries

The existing R33 toolchain has synthetic tests and offline diagnostics. A successful synthetic test is not evidence of performance on real astrophotography data. Real RAW/FITS datasets, exact licensing, same-source runs through StarStack and each reference application, and visual review remain required before making quality claims.
