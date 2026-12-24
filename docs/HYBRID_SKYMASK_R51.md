# R51 Hybrid Sky/Foreground Mask Architecture

StarStack R51 implements the three-layer hybrid sky/foreground separation pipeline:

1. **Layer 1 — Structural / Semantic Prior**
   - **Active by default (zero extra APK size)**: DP Global Optimal Horizon Seam (`rust/src/skymask.rs::dp_ridge_curve_from_lum`) computes a single globally optimal continuous ridge curve across the full frame width using:
     - Vertical luminance drop (bright sky above, dark mountain below)
     - Per-column local sky threshold (immune to dim side glow and bright Milky Way core)
     - Smoothness + quadratic bend penalty (immune to overhanging dark branches and bright village lights)
   - **Optional AI hook (Step 2)**: Implement `SkySemanticSegmenter` in `android-app/src/main/kotlin/com/muse/starfieldstacker/SkySemanticSegmenter.kt` with any quantized TFLite/ONNX night-sky model and export its float32 LE probability map via `writeLittleEndianTo(...)`. Pass `semantic_mask_file`, `semantic_mask_w`, `semantic_mask_h`, and optional `semantic_weight` (default `0.65`) to `job_mask_render`.

2. **Layer 2 — Multi-Frame Physical Verification (`rust/src/linear/masks.rs::refine_mask_with_motion_s`)**
   - Samples up to 4 well-spaced aligned frames during linear stacking.
   - Compares median unaligned residual (`v_static`) vs star-aligned residual (`v_sky`) using `motion_mask::motion_sky_probability`.
   - Static ground/foliage/lights lock to `0.0`; rotating sky/Milky Way/dim glow lock to `1.0`; textureless areas fall back smoothly to Layer 1.

3. **Layer 3 — Guided Filter Edge Snapping (`rust/src/skymask.rs::guided_filter_mask`)**
   - Fast separable box-sum Guided Filter (`radius=6`, `eps=0.008`) snaps mask edges directly onto the reference frame's real mountain ridge and fine foliage without halo or dark fog.

## A/B Environment Flags (Rust)
- `SF_DP_HORIZON=0`: fall back to R50 per-column scan
- `SF_GUIDED_FILTER=0`: disable Guided Filter edge snapping
- `SF_MOTION_MASK=0`: disable multi-frame motion consistency refinement
- `SF_LEGACY_CELL_MASK=1`: fall back to legacy `cell_mask` + silhouette carving
