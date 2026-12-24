# StarStack external astrophotography benchmark (v67.4.32 baseline / v68.0 test harness)

## Purpose

This benchmark separates three questions that must not be conflated:

1. **Input compatibility**: can StarStack decode the source file and preserve its linear values/metadata?
2. **Algorithm quality**: given the same input frames and settings, how do registration, calibration, rejection, integration and trail handling compare?
3. **Rendering quality**: how do tone mapping, color, denoise and sharpening change the final display image?

Never compare a StarStack tone-mapped JPG against a PixInsight/Siril linear FITS and call the difference a stacking result. Compare linear outputs first (same crop, dimensions, registration reference and bit depth), then compare display renders separately.

## Public datasets located

The machine-readable list is `benchmarks/datasets.json`. The first-pass sources include:

- AstroPix CR2 practice frames: M31/M42/M45 and other targets, with dark and bias archives and published reference results. Camera/exposure details are documented on the source page. The author asks users to link/credit when sharing results.
- SR Astrophysics: several DSLR targets with CR2/JPG/FIT plus light/dark/flat/bias material for the listed datasets. The page is copyrighted and does not state a blanket redistribution license; keep downloaded material private unless permission is obtained.
- Siril community nightscape tutorial: a Milky Way RAW set with 10 lights, 15 darks, 15 flats and 20 bias frames, plus Siril scripts and FIT/TIFF outputs. This is the strongest first-pass public dataset found for testing both star-aligned sky and unregistered foreground workflows; the post does not state a blanket redistribution license.
- Nocturne Seestar samples: FITS subframes and integrated masters, CC BY 4.0 with attribution.
- OriginStack sample sessions: real FITS sessions, calibration frames and some reference outputs/checksums.
- StarTrailStacker streak tiles: hand-labelled 512px streak tiles suitable for detector evaluation, not full-frame multi-exposure stacking.
- Siril official practical cases: M27 (1.8 GB), NGC2359 (8.7 GB), NGC3572 (7.8 GB), Didymos (4.4 GB), OU4 (4.2 GB) and comet C/2023 E3 ZTF (2.9 GB). These are useful real-world deep-sky reference sessions, but should be downloaded selectively rather than bundled.
- IMO Video Meteor Database: per-frame meteor positions/brightness, sum images and short animations; the complete internal archive exceeds 1 TB, so it is a trajectory/event reference rather than a convenient DSLR RAW sequence.
- StarFans official site: current page lists v1.1.7 and advertises wide-field/deep-sky stacking, star trails, stacked timelapse, meteor stacking, narrowband composition and post-processing. Its site says star alignment references Siril and that a GPL source release is planned; do not assume the complete source is already published.
- raw.pixls.us samples: broad RAW decoder compatibility corpus, not a curated astrophotography quality set.

The source images are not bundled in this repository. Respect each source's license and attribution requirements. See `benchmarks/datasets.json` for intended use and limitations.

## Test matrix

| Track | Primary data | Compare | Measurements |
|---|---|---|---|
| Deep sky RAW | AstroPix CR2 + calibration | StarStack, Siril, DSS, PixInsight (if licensed) | decode success, star FWHM, background noise, rejection artifacts, faint-structure retention |
| Deep sky FITS | Nocturne / OriginStack FITS subframes | StarStack (after FITS input is implemented), Siril, PixInsight | FITS scaling/axes, frame grading, registration, integrated SNR, background |
| Nightscape | Matched RAW/JPG burst sequence when obtained | StarStack, Sequator, StarFans, Starry Landscape Stacker | star alignment residual, sky/ground mask leakage, edge crop, foreground ghosting |
| Meteor | Labelled streak tiles + full sequence when obtained | detector-only first; full compositing only with sequence | precision, recall, false positives, trail continuity and background contamination |
| Star trails | Full same-camera sequence when obtained | StarStack, StarStaX, StarFans, Sequator | gap count, line continuity, clipping, color consistency, fade curve |

## Reproducibility rules

1. Record archive URL, download date, license, SHA-256, camera, lens, ISO, exposure, temperature and frame count.
2. Preserve originals; never overwrite or re-encode source RAW/FITS.
3. Keep each software's native defaults as a separate run, then perform a second controlled run with matched settings where possible.
4. Record software version, OS, CPU/GPU, RAM, output format, bit depth, crop and all options.
5. Compare **linear data** for stacking. Compare rendered JPG/PNG only in a separate rendering track.
6. Report failures and unsupported formats. Do not silently omit rejected frames.
7. Include visual crops at 100% and full-frame views in the report.

## Local image metric helper

Install dependencies:

```bash
python -m pip install -r tools/requirements-astro-benchmark.txt
```

Run against exports from multiple programs:

```bash
python tools/astro_benchmark.py \
  --json benchmarks/run-001.json \
  starstack-linear.tif siril-linear.tif pixinsight-linear.fit
```

The helper reads common camera RAW files through optional `rawpy` (linear demosaic, no auto-brightening, gamma 1.0), plus JPG/PNG/TIFF and 2D/RGB primary-HDU FITS. It reports tile-detrended robust noise, coarse background non-uniformity, star-candidate count, median candidate FWHM proxy, bright-star SNR proxy and global-peak pixel fraction (not a sensor-clipping detector). These are **screening indicators**, not absolute photometry. The candidate detector is intentionally generic and can miscount nebulosity, hot pixels, diffraction spikes and crowded fields. Always inspect results visually and use a domain-specific catalogue/photometric pipeline for final claims.

Reference algorithms and tests:

```bash
python tools/reference_stack.py --input frame01.tif frame02.tif frame03.tif \
  --align-to-first --method sigma_clip --output reference_sigma_clip.tif
python -m unittest discover -s tools -p 'test_*.py' -v
```

The reference harness includes translation-only phase correlation, mean/median/MAD sigma-clip/max projection and a dark/flat calibration reference. It is a transparent test oracle, not the production Rust engine or a claim of equivalence to commercial software. The synthetic smoke output is recorded in `benchmarks/synthetic_smoke_report.json`; it is explicitly synthetic, not a real RAW/JPG benchmark.

## Baseline source audit findings

- The current Rust engine contains separate modules for star detection, registration, frame quality, calibration, sky masks, satellite/streak analysis and star-trail accumulation.
- FITS is currently implemented as a **linear 16-bit export** path (`rust/src/writers.rs`); the current app's image import path does not yet expose FITS as a normal input source. FITS ingestion is therefore a genuine capability gap, not a completed feature.
- The current `ROADMAP.md` already records that calibration-frame behavior has only synthetic-data coverage and needs device/real-data validation.
- Existing Rust tests include synthetic star fields and calibration/registration/trail tests. These remain useful regression tests but do not replace external RAW/FITS validation.

## First-pass limitations

The current execution environment used for this audit does not include Rust/Cargo, Android SDK/NDK, Windows, or licensed desktop astrophotography applications, and network access from the local build container is unavailable. Therefore this pass can prepare and validate the benchmark harness and source changes, but cannot honestly claim a completed native Rust test run, downloaded external RAW archive, or direct PixInsight/Siril/Sequator/StarFans execution. Use the GitHub Actions engine workflow for the Rust test run after uploading this source package, and reserve one Xiaomi 17 check for the final APK.
