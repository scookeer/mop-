# StarStack （星野堆栈）

English | [中文](README.md)

**Stack night-sky photos on your Android phone: align on the stars,
freeze the foreground.**

Current version: **v72.3.20** (Build 209 / versionCode 474 / crate 6.17.7, APK sha256 `49620030de0c8b53aef9c7fcce93270cb564e8a7c19cf77ea6a4aad75c762736`)

Download (GitHub Release, APK only):

https://github.com/scookeer/mop-/releases/download/build-209-v72.3.20/StarStack-v72.3.20-debug.apk

> Status, stated plainly: v72.3.15 passed cargo (383+11),
> Kotlin 0 errors, JUnit 239, the synthetic anchor (md5 141200c0)
> and a fully green GitHub Actions build (#198). The optional
> noX pack is imported READY on device (sha256 verified); after
> this version fixed the whole-frame heap OOM, on-device M42
> four-frame runs on a Meizu 20 measured AI denoise
> effective=1 (changed 18.645%), star shrink effective=1
> (changed 0.125%), and both effective=1 together — real AI
> effectiveness proven on device for the first time
> (experimental, off by default; an AI-on run takes on the
> order of 10 minutes, and visual benefit across more scenes
> is still to be compared). AI shrink/denoise and the
> screening-history arm are all off by default; with them off,
> output is byte-identical to before. The self-trained denoise
> model (2.19MB) and ONNX Runtime (arm64, deflate-packed) are
> bundled (APK about 42.96MB). Shrink/denoise need the optional
> noX pack (about 109MB):
> https://github.com/scookeer/mop-/releases/download/nox-pack-v1/nox_color_fp16-v1.zip
> Unzip and import the onnx from a local file in Parameters
> (the app itself downloads nothing); without it, enabling AI
> reports effective=0/no_model_pack explicitly. Real screening
> calibration is not yet verified. Device reports welcome.

## Why

Single night-sky frames are noisy; stacking suppresses the noise floor
and brings out the Milky Way and faint stars. The traditional workflow
waits until you are home at a computer — convert formats, then align
and stack in desktop software such as Sequator. StarStack moves that
chain onto the phone: shoot, pick frames, stack, done — no format
conversion first.

Acceptance standard: stacked detail and noise must measurably beat a
single frame. Every release is checked four ways on the same crop at
100% — single frame / Siril 1.4.3 / Sequator / StarStack. Metrics are
auxiliary; the finished image decides.

## Modes

- **Landscape**: sky aligned on the stars, foreground (mountains,
  trees, buildings) frozen, feathered at the horizon. AI semantic
  sky mask keeps fine branches; manual paint correction supported,
  with an explicit warning when the manual weight is too low to act.
- **Pure sky / deep sky**: full-frame alignment, light-pollution
  removal and deep-sky tone; Lanczos-3 resampling; star-colour
  calibration (SPCC route, see limits).
- **Star trails**: maximum stacking with frame-join handling; since
  v72 the result page can render a frame-by-frame star-trail growth
  video ending on the finished image.
- **Meteors**: noise-reduced stack that keeps meteor trails, with a
  per-trail keep/drop list; since v72 the result page can render a
  real-time meteor-shower video (real meteors flashing across a clean
  base in frame order, trails fading away).
- **Comet**: alignment entry following the comet's motion.
- **Panorama**: same-camera, same-focal-length frames stitched after
  star-based focal/orientation estimation; background keepalive.
- **Timelapse** (new in v70): star-aligned stabilisation, frozen
  foreground, deflicker, video export. v71 fixes a same-process
  second-run crash.

UI (fully redesigned in v70): home cards per mode group, three-step
wizard (pick frames → parameters → result), explained and grouped
parameters, cancellable runs, long-press compare against a single frame.

## Input and output

- **Input**: DNG and direct camera RAW from seven brands (Canon,
  Nikon incl. HE/HE*, Sony, Fujifilm, OM System, Panasonic, Pentax;
  Bayer sensors). Non-Bayer data such as Fujifilm X-Trans is rejected
  explicitly, never silently downgraded to the preview image.
  JPEG/PNG supported; mixed portrait/landscape groups auto-rotated.
  Since v71.1, whole-group TIFF input (8/16-bit and float,
  LZW/Deflate, linear/sRGB domain auto-detection with manual
  override) and FITS input (incl. Bayer colour demosaic) work in
  stacking modes; they do not mix with RAW/JPG groups, and
  unsupported compression/formats are rejected explicitly.
- **Calibration frames**: dark / bias / flat, full chain. Since v71
  the CFA-domain path is the default when calibration frames are
  provided (skipped automatically when none are): detection/alignment
  separated from accumulation, bad-pixel detection including the
  master-frame noise term, explicit warnings on mis-selected
  calibration frames, switchable bias subtraction. Shoot flats in the
  same session, lens and focal length — borrowing flats across
  sessions overcorrects; the app warns but does not hard-clamp gain.
- **Output**: 16-bit PNG/TIFF, 32-bit FITS, JPEG.
  Fully offline, no account, nothing uploaded.

## Landscape auto-mask (AI + physical consistency)

Landscape sky/ground separation fuses three routes, no manual
painting needed: brightness-cliff fitting (pixel-level fit to the
real ridge line, passing through overhanging branches), multi-frame
moving/still consistency (what is still in original coordinates is
ground; what aligns under the star transform is sky), and AI
semantic segmentation (U2NetP + ncnn native library, automatic
fallback to the first two routes). A false-star gate keeps village
lights and near-black noise from dragging the horizon into the ground.

## Processing details

- Star detection and triangle-matching alignment with polynomial
  refinement and chained-alignment rescue; per-frame quality
  assessment drops or down-weights bad frames; typical median
  residual about 0.5px.
- Robust sigma accumulation and multi-tier clean denoise
  (light / faint-star-safe / strong) that does not fatten faint stars.
- Background gradient flattening, Milky Way enhancement (fading near
  the horizon), near-black foreground de-purple.
- Camera RAW decode cache on disk, each frame decoded once; the
  checkpoint is disabled and disclosed when HDR / drizzle / partial
  freeze is on.
- Multi-core parallel, cancellation effective in about a second;
  checkpointed tasks resume after interruption with pixel-identical
  results.

## v72.3.20 highlights (S1 shrink experimental + ORT removed)

- **ORT/AI/nox entry removed**: APK 42,984,518B -> 27,812,228B. Legacy AI denoise/shrink entries removed; AI is phase-2 work.
- **S1 over-peak shrink (experimental, off by default)**: ncnn full25 starless + over-peak return; host combined arm half-height -7.83 to -11.81%, weak-star prom<0.9 share 0-2.37% (on-device verification in progress). Conflicts with PNG16/TIFF/FITS prompt a three-way choice before start; format is never changed silently.
- **v72.3.19 defect**: that build's native library lacked the shrink entry point (S1 always eff0); its Release has been deleted, do not use it. v72.3.20 fixes this and adds dual JNI symbol guards that fail the build if missing.
- **Signing note**: temporary debug signing differs from older builds; uninstall the old version before installing.

## v72.3.18 highlights (M42 bright-box fix)

- Root cause: the Milky-Way wide-band background layer
  spread the bright nebula core through box blur into a
  square-footprint pedestal (about x2712-3408/y1560-2304);
  not display stretch, valid coverage, alignment or tone
  tiling.
- Fix: ds_bright wide_cap default 2.0 -> 1.2. Host
  12-frame four-edge steps 8.35/11.37/11.55/5.93 ->
  5.51/10.85/8.07/2.86 DN (all edges at or below the
  Siril same-coordinate reference); gradient peaks down
  another 5-13%, edge width unchanged.
- Side effects, stated plainly: whole-image wide-band
  recalibration, not a local patch (far non-box region
  changed 45.9%, mean_abs 1.10 DN); prom40 retention
  89.7-95.3%, lap -8.8%; synthetic anchor (yanglei measure)
  141200c0 unchanged on four arms. NGC/M45 host
  regression not measured.
- Verified: cargo 385+11, Kotlin 0 errors, JUnit 250,
  Actions #201 green, APK 42,984,518 B.

## v72.3.17 highlights (batches 12+13 explicitness, defaults unchanged)

- **About/feedback/share/preview/storage (batch 12)**:
  single source for About links with missing-link
  notice; truthful feedback prefill; share-prune
  deletions reported; timelapse preview placeholder
  instead of fake frames; storage stats on About page.
- **Failure explicitness (batch 13)**: SPCC/HDR early
  failures no longer misreport reasons (not_run),
  calib_requested unified, always-written keys
  completed, checklist detect reason passed through.
- **Verification**: cargo 385+11, Kotlin 0 errors,
  JUnit 250, anchor 141200c0 byte-identical on four
  arms, Actions #200 green, APK 42,984,418B.
  Defaults off, closed-state pixels unchanged.

## v72.3.16 highlights (batches 10+11 explicitness, defaults unchanged)

- **Feedback/selection/history (batch 10)**: same-second
  feedback saves no longer overwrite; oversized result
  image dropped with explicit note; mixed-size diag always
  writes frame counts/size groups/canvas; pure-JPG space
  precheck before start; screen-history triple always
  written, invalid baseline explicit (out-of-range never
  faked as effective).
- **Six-mode entry (batch 11)**: empty/single-frame/comet
  under 3/pano over-limit/unknown mode all explicit via
  start triple (requested/effective/reason) with UI
  pre-block; mode switch clears run-state residue.
- **Verified**: cargo 385+11, Kotlin 0 errors, JUnit 243,
  anchor 141200c0 byte-identical on four arms, Actions
  #199 green, APK 42,977,598B. Defaults off, closed-state
  pixels unchanged.

## v72.3.15 highlights (batches 7+8+9 explicitness, defaults unchanged)

- **Pano/timelapse/trail/picking (batch 7)**: pano RAW/JPG
  mixed ordering fixed, clamped timelapse selection stated,
  trail 0-frame explicit error, pano over-limit import
  stated, pano save failure stated.
- **Parameter switches (batch 8)**: clip_chroma_guard /
  gradient_level now write requested/effective/reason
  triples with disabled-state reasons; interp_cubic
  residue removed, legacy key stated, never overrides
  lanczos3.
- **Export/share (batch 9)**: single exportPlan;
  FITS/PNG16/TIFF downgrades stated in label and diag
  (effective granularity tiff16/fits16/fits32/
  tiff16_float); share files always rewritten (no stale
  file impersonation), failures stated; portrait mask
  direction mismatch stated in preview
  (mask_paint_ignored always written); API<29 FITS to
  Downloads.
- **Verification**: three patches serial, zero rejects
  (offsets only), cargo 383+11, Kotlin 0 errors,
  JUnit 239, anchor 141200c0 byte-identical, Actions
  #198 green, APK 42,965,498B. Defaults off, closed
  pixels unchanged.

## v72.3.14 highlights (storage governance + checklist, defaults unchanged)

- **Storage-cap fixes (batch 5)**: cap purge now covers
  ai/preview/mask files (previously freed=0, cap never
  converged); the noX pack and resumable checkpoint use one
  exclusion set for cold/session purge (no more accidental
  deletion); session purge coverage matches cold purge
  (diag/history/mask/pano); usage counts root-level large
  files. The current result group is kept during cap purge,
  so Save-to-album is no longer blocked by cleanup; saving
  with no result now shows explicit feedback.
- **Checklist explicitness (batch 6)**: comet mode always
  writes comet requested/effective/reason and a checklist
  entry; drizzle/meteor-enhance intent cleared by mode is
  reported with a reason; meteor enhance writes structured
  diag keys (level/planned/applied px).
- **Verification**: two patches serial (one batch-6 hunk
  hand-aligned for a comment-text difference), cargo 380+11,
  Kotlin 0 errors, JUnit 236, anchor 141200c0 byte-identical
  on all four arms, Actions #197 green, APK 42,956,866B.
  All experimental switches off by default; off-state pixels
  unchanged.

## v72.3.13 highlights (experimental, off by default)

- **AI actually effective (first on-device proof)**: v72.3.12
  arms all hit the same OOM (one whole-frame float allocation
  of 290,742,352B against a 512MiB heap). This version streams
  the AI input: argb mmap off-heap, nox tile512/step256 direct
  write, histogram denoise statistics with row-band
  accumulation — zero whole-frame Java heap allocation; a
  provider OOM falls back to the first pass with
  reason=out_of_memory stated. Meizu 20, M42 four frames:
  denoise effective=1 changed 18.645%, shrink effective=1
  changed 0.125%, both effective=1 together. Cost: an AI-on
  run takes on the order of 10 minutes; off by default.
- **APK size**: native libs are deflate-packed
  (useLegacyPackaging), APK 69,270,806 -> 42,951,086B
  (26.3MB smaller); extracted at install, so disk use is
  roughly doubled for the libs.
- **Verification**: two patches applied with zero rejects,
  cargo 379+11, Kotlin 0 errors, JUnit 228, anchor 141200c0
  byte-identical, Actions #196 green. Off by default.

## v72.3.12 highlights (experimental, off by default)

- **noX inference failure disclosed + fallback**: after READY
  import, on-device arms still hit inference_failed with the
  error swallowed. Diag now always writes ai_error_stage/
  class/message (+b64 original) and the actual provider; on
  OrtException without XNNPACK it closes the session and
  retries once on XNNPACK (provider=xnnpack_fallback); OOM /
  link errors are not retried. Host session + single tile is
  eff1 (fp32 IO, fp16 internals); on-device eff1 pending.
- **SPCC/flat disclosed**: SPCC solve failure now reports
  requested=1/reason=not_solved (was silently 0);
  flat_applied is written from fact, not inferred.
- **PNG16 downgrade disclosed**: without lin16, PNG8 fallback
  reports effective=png/reason=missing_lin16 with copy.
- **Verification**: three patches serial, zero rejects; cargo
  379+11, Kotlin 0 errors, JUnit 227, anchor 141200c0
  byte-identical, Actions #195 green, APK 69,270,806B.
  Off by default.

## v72.3.11 highlights (experimental, off by default)

- **AI diag correction block**: on-device v72.3.10 eight-arm
  retest still showed requested=0 because the amend ran after
  diag was written. Fallback now syncs DiagDump correction
  (superseding the pass-1 checklist) and the summary head.
- **Verification**: cargo 379+11, Kotlin 0 errors, JUnit 226,
  anchor 141200c0 unchanged, host enabled arms requested=1,
  Actions #194 green, APK 69,270,810B. Off by default;
  on-device retest pending.

## v72.3.10 highlights (experimental, off by default)

- **AI enabled-state diag fix**: on-device v72.3.9 five-arm runs
  showed requested=0/empty reason with AI on — the two-pass
  fallback checklist inherited pass-1 (AI off) zeros, and task
  snapshots did not restore the AI switches. Fallback now rewrites
  the checklist to requested=1/effective=0/reason (e.g.
  no_model_pack); snapshots save/restore AI and bg-extract.
- **Deepsky tone stated**: zeroed outside sky/deepsky modes now
  always writes tone_deepsky requested/reason=mode_not_deepsky.
- **Copy aligned**: AI denoise description/warning now state the
  experimental two-pass behaviour and fallback explicitly.
- **Verified**: cargo 379+11, Kotlin 0 errors, JUnit 225, anchor
  md5 141200c0 unchanged, host enabled-state arms requested=1
  (no-pack reasons stated), GitHub Actions #193 green, APK
  69,270,810B. Defaults unchanged (all off); on-device AI
  effectiveness, noX import and output look not yet verified.

## v72.3.9 highlights (experimental, off by default)

- **AI denoise/shrink enableable (off by default)**: bundled
  self-trained denoise model fp16 (2,194,382B, project-owned,
  provenance in-package) + ONNX Runtime 1.32.0 arm64-only.
  Both need the optional noX pack for star-layer separation,
  imported explicitly from a local file on the parameter page
  (about 109MB, not in the base APK, no network); without the
  pack, enabling reports effective=0/no_model_pack, pixels
  unchanged. Dense fields get density/changed fallback, stated
  in diag. On-device on/off comparison not yet verified.
- **Screening-history arm (experimental, off by default)**:
  when enabled, the median score of the last 3 successful runs
  of the same scene raises the downweight line (coefficients
  0.92/0.75, not calibrated on real bad frames), keep>=3 guard,
  diag always writes requested/effective/reason.
- **Size**: APK 69,270,806B (+38,519,880B vs v72.3.8, ORT .so
  stored uncompressed); 16KB page alignment verified.
- **Verified**: cargo 379+11, Kotlin 0 errors, JUnit 218,
  anchor md5 141200c0 unchanged, GitHub Actions #192 green.

## v72.3.8 highlights

- **AI chain code landed (off by default)**: shrink/denoise switches,
  gating and ai_chain diag definitions; no model asset or runtime
  bundled, enabling reports not-effective, no default/pixel changes.
- **About version fix**: title follows versionName, no hardcoded version.
- **Verified**: cargo 375, Kotlin 0 errors, JUnit 197, anchor
  md5 141200c0 unchanged, GitHub Actions #191 green.

## v72.3.7 highlights

- **Calibration diag completed**: dark/bias subtracted keys are always
  written (0 when no calibration frames), and a new flat_applied flag
  shows whether flat correction took effect; nothing fails silently.
- **Comet copy fix**: removed references to a manual marking entry that
  does not exist; auto-location failure now says to retry with another set.
- **Verified**: cargo job 23 passed, Kotlin 0 errors, JUnit 174 passed,
  synthetic anchor md5 141200c0 unchanged, GitHub Actions #190 green.
  No default or pixel changes; real calibration/comet chains await
  real-material verification.

## v72.3.6 highlights

- **Scene presets**: one-tap deep-sky / landscape / meteor presets that
  only batch-set existing parameters; background normalization defaults
  on only in the deep-sky preset, off globally.
- **Feedback local save**: feedback bundles can be saved to
  Download/StarStackFeedback with explicit failure reporting; no network
  permission restored, email feedback unchanged.
- **Diagnostic dialog / storage cap**: old diagnostic logs are
  acknowledged after display instead of re-popping on cold start;
  storage-cap cleanup now covers band/frame/calib work files.
- **Validation**: Kotlin 0 errors, JUnit 174, GitHub Actions #189 green.
  Device verification in progress; screening coefficients and AI runtime
  unverified and not included.

## v72.3.5 highlights

- **Screening fallback**: when bad frames are the majority, median
  baselines get polluted and bad frames slip through; the background
  baseline is now p25 and the flux fallback p75. In a 70%-overexposed
  group, 14/14 bad frames are flagged with 0 good frames excluded
  (group guard downgrades to downweighting). Real bad-frame detection
  still awaits device/real-material verification.
- **Dual-fallback screening (not wired, stated plainly)**: the
  history-baseline arm screen_dual is in the engine and simulated
  dark-scene majority-bad detection is 100% with 0 false exclusions,
  but the history-score source is not wired up; production still uses
  the original screen path.
- **HDR no-op fix**: with HDR on but no bracket (no_bracket), output
  used to differ 7.19% from HDR off; accumulation is now gated on
  requested&&effective, and same-exposure on/off output is
  byte-identical (0% changed). Real-bracket highlight recovery still
  awaits real bracketed sequences.
- Earlier v72.3.4: bright square pedestal, checkpoint storage and
  four parameter-switch fixes.
- **Validation**: cargo lib 368 + synthetic 11 both profiles, JUnit
  161, anchor byte-identical, GitHub Actions #188 green. Device
  verification in progress.

## v72.3.4 highlights

- **Bright square pedestal fix**: the square bright plateau around
  nebula cores in deep-sky results (wide-band Milky Way and local
  contrast box blurs spreading the core) is gated off; artefact excess
  12.33→3.00/255, square edge gone, M42 weak-star/texture metrics not
  reduced, landscape output byte-identical. Residual 3.00/255 remains
  above the ≤2 target, stated plainly.
- **Checkpoint storage governance**: per-run terminal enforcement keeps
  only the latest checkpoint, diag reports true post-cleanup residue,
  cold-start purge is race-safe, task ids no longer collide across
  processes. Simulated 10 consecutive runs: net growth 0.
- **Four parameter-switch fixes**: clip_chroma_guard actually wired,
  gradient_level deep-sky skip stated instead of misreported,
  normalize_bg UI default aligned with the engine, comet radius
  labelled automatic. Each switch verified by on/off experiments.
- Earlier v72.2–v72.3.3: frame screening, meteor enhancement,
  background extraction, anchor regression in CI, fixed signing for
  overlay upgrades, AI matting same-process crash fix, SPCC verified
  on device.
- **Validation**: cargo lib 367 + synthetic 11 both profiles, JUnit
  161, anchor byte-identical, GitHub Actions #187 green. Device
  verification in progress.

## What changed in v72.0.0

- **Real-time meteor-shower video**: generated from the meteor-mode
  result page without re-running the stack; the clean base stays
  fixed while extracted real meteors appear in real frame order, draw
  out quickly and fade, keeping their source-pixel colours.
  Aircraft/satellite trails are excluded; no usable meteors is an
  explicit error. Short/weak meteors may not pass the trail-length
  gate and will not enter the video; the trail-removed base may keep
  a very faint residual shadow.
- **Star-trail growth video**: frame-by-frame reveal from the
  star-trail result page, ending held on the finished image; fewer
  than 10 frames is an explicit prompt, no video. Video generation
  runs with foreground-service keepalive.
- **Photo selection**: batch accumulation with de-duplication breaks
  the system picker's 100-photo cap; single-layer folder import
  (subfolders/non-photos/duplicates counted and disclosed); format
  filter All/JPG/DNG/RAW/TIFF/FITS by file extension, with the
  filtered-out count shown — pick only one format without tapping
  through every frame.
- **Weak-meteor retention fix (on by default)**: widened short-trail
  gate plus collinear-fragment bridging; summary now reports
  detected/removed/retained separately. On the host truth set a short
  meteor recovered from 0.70 to 0.92 coverage, with zero added false
  retention on real sequences. Extremely weak meteors can still be
  missed.
- **New icon**: meteor over a frozen ridge.
- **Validation**: cargo both tiers lib 353 + synthetic 11, JUnit 117,
  deep-sky anchor byte-identical to v71.2.0, GitHub Actions #174
  fully green. On-device video encoding/direction/residual shadow,
  selection changes and weak-meteor re-stack still to be verified.

## What changed in v71.2.0

- **Share package follows the chosen format**: the share bundle used
  to hardcode PNG16 (choosing FITS/TIFF only affected save-to-gallery);
  the bundle's main file is now the selected format, plus a _view.jpg
  preview.
- **TIFF16 export uses lossless Deflate**: about 35% smaller (0.647x
  measured on real pixels), pixel-identical, linear ICC unchanged;
  TIFF 16-bit is the recommended everyday save format.
- **diag label fix**: frame_sources now reports the real input format
  (TIFF was mislabelled FITS).
- **Validation**: cargo both tiers lib 351 + synthetic 11, JUnit 108,
  landscape/deep-sky anchors byte-identical to v71.1, GitHub Actions
  #173 fully green. On-device share formats / TIFF export timing TBD.

## What changed in v71.1.0

- **TIFF input, full chain**: 8/16-bit integer, half float, 32-bit
  float, grey/RGB/RGBA, uncompressed/LZW/Deflate, orientation tags;
  BigTIFF/JPEG-compressed/CMYK and friends are rejected explicitly.
  Linear/sRGB domain auto-detection (Siril linear TIFF16 is no
  longer double-darkened; midtone 0.18 preserved) plus a manual
  override in the parameter page, with the decision disclosed in diag.
- **FITS fixes**: Bayer colour-camera FITS now demosaics correctly
  (previously silently treated as grey), compressed FITS is rejected
  explicitly, and diag/summary disclose the input format.
- **Validation**: 20 samples pixel-compared, M20 FITS/TIFF arms both
  at 0.09px residual; cargo both tiers lib 349 + synthetic 11,
  JUnit 108, landscape/deep-sky anchors byte-identical to v71,
  GitHub Actions #172 fully green. On-device verification in progress.

## What changed in v71.0.0

Two major versions since the last public release, v68.35.1:

- **v70**: full UI redesign; advanced timelapse; five audit lines
  merged (posts split, Winsorized rejection off by default, linear
  high-score star detection on by default, CFA calibration, deep-sky
  Lanczos-3 resampling); deep-sky tone switch that could not turn
  off, fixed; panorama/timelapse background keepalive.
- **v71 timelapse crash fix**: the AI matting model is cleared and
  reloaded per run with capped inference threads; host peak memory
  1011→673MB; same-sequence reruns reuse the prior without a second
  inference.
- **v71 calibration CFA fix round** (P1–P8 plus edges): M31 valid
  frames 22→27, no more frame loss; M42 edge bright spots 2859→9,
  magenta pixels 666→0; mis-selection guards; diag
  requested/effective disclosure; summary wording fixes.
- **Validation**: 39-arm matrix (key / cross-group / anchors /
  guards) completed; cargo default and camraw tiers green
  (lib 341 + synthetic 11); Kotlin type check 0 errors; JUnit 108;
  GitHub Actions #169 fully green. No-calibration anchors judged by
  magnitude (linear-domain mean abs diff ≤0.06/65535, edge effect);
  one note kept: anchor-m45 edge spots 54→241.
- **On-device verification in progress**: consecutive same-process
  timelapse/landscape/pure-sky runs, calibration chain, SPCC on/off
  difference and other checklist items are not yet closed.

## Known limits, stated plainly

- Fujifilm X-Trans is not supported yet (explicit error, no silent
  downgrade).
- SPCC colour calibration needs target coordinates and its gain is
  conservative; empty/invalid coordinates or an unavailable catalogue
  are intercepted before start or disclosed in the summary, never
  silently skipped.
- HDR still needs real bracketed sequences for final validation
  (current validation is semi-synthetic).
- Drizzle is experimental and off by default; net gain unproven.
- v72 videos are not yet device-verified: encoding time, direction
  appearance, base residual shadow and screen-off keepalive await
  device reports; short/weak meteors may not enter the meteor video,
  and extremely weak meteors can still be missed.
- Verified on device (Xiaomi 17, previous public release): Canon
  EOS 60D 40 CR2 pure sky valid 40/40, median residual 0.49px;
  Nikon 10 NEF landscape valid 9/10, median residual 0.65px;
  small-foreground auto-freeze closed on 66 DNG frames.
- Known gaps: M42 nebula texture about 71% of Siril; NGC 7000 grain
  about 6% above Siril; SPCC colour shift about 1/5 of the gain;
  panorama near foreground may ghost from parallax. Not yet
  implemented: JPEG-XL compressed DNG, standalone lens-distortion
  correction.
- Dangerous parameter values persist without a startup re-check;
  same-process consecutive-run regression coverage is still being
  filled in.

## Tech

- Engine: Rust, talking to the UI over JNI; runs and tests standalone
  on the host (`sfcli`). Camera RAW decoded via LibRaw FFI.
- UI: Kotlin + Jetpack Compose.
- Building needs JDK 17, Android SDK, NDK, Gradle and Rust; see
  `BUILD_README.md` in the source tree, history in `CHANGELOG.md`.
- CI is blocking: engine tests and Kotlin unit tests must pass
  before packaging.

## Feedback and test data wanted

There is a feedback group on the author's Douyin profile (search
the profile in the Douyin app to join); on GitHub, please open an
Issue. Reports
help most with: phone model + photo format (DNG/CR2/NEF/ARW/JPG) +
frame count + mode; for problems, attach the result screenshot and
the in-app diag/summary export. Especially wanted: RAW from more
brands, deep-sky sets with dark/bias/flat frames, real HDR brackets,
hard-to-matte landscapes (fine branches, water, snow).

## Gaia star catalogue and non-commercial use

This app is currently **non-commercial** (including its GitHub
release). The bundled catalogue
`android-app/src/main/assets/spcc/gaia_dr3_g11.spccpack` is a Gaia DR3
subset (all-sky phot_g_mean_mag <= 11, 1,247,240 stars with
ra/dec/phot_g_mean_mag/bp_rp, queried via the Gaia Archive TAP and
packed in SFSPCC02 grid format with CRC32). Source: ESA/Gaia/DPAC.

Credit: ESA/Gaia/DPAC. This work has made use of data from the
European Space Agency (ESA) mission Gaia
(https://www.cosmos.esa.int/gaia), processed by the Gaia Data
Processing and Analysis Consortium (DPAC).

Gaia data is licensed under **CC BY-NC 3.0 IGO** (Creative Commons
Attribution-NonCommercial 3.0 IGO):
https://creativecommons.org/licenses/by-nc/3.0/igo/ .
Any commercial use requires prior ESA authorisation
(data.licences@esa.int); commercial authorisation is not confirmed.
If this app ever becomes paid or commercial, the catalogue must be
licensed or removed first. Full notice:
`android-app/src/main/assets/spcc/NOTICE-GAIA.txt`.

Note: the star-colour calibration here is a Gaia BP-RP colour-index
regression (plate solving + aperture photometry + robust linear
regression), not spectral-integration SPCC; on failure it falls back
and is labelled `approx-starcolor-not-spcc`.

The project licence has not been chosen yet.

## Credits

- The "align the sky, freeze the ground" idea follows the freeze
  ground feature of the Windows app Sequator — functional inspiration
  only; no Sequator code, name or assets are used. This is an
  independent implementation.
- Star detection and alignment are ported from
  [OpenSkyStacker](https://github.com/BenJuan26/OpenSkyStacker)
  (Benjamin Schubert, MIT License): StarDetector, FOCAS triangle
  matching and post-alignment averaging, extended here with robust
  multi-tier detection, polynomial refinement, chained-alignment
  rescue, sky mask with frozen-ground compositing, background
  gradient flattening and meteor maximum fusion. The MIT licence text
  is in the in-app NOTICE and the OpenSkyStacker repository.

Keywords: android astrophotography, star stacking, landscape
astrophotography, milky way stacking, sequator alternative, siril
alternative mobile, RAW stacking, DNG stacking, star alignment,
foreground freeze, deep sky stacking, timelapse deflicker,
星野堆栈 手机堆栈 银河堆栈 星空堆栈 安卓天文摄影 RAW堆栈 地景冻结
