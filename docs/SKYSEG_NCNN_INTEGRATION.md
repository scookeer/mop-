# R52: skyseg-ncnn Model Bundling & Build Guide

R52 bundles the real U2NetP FP16 sky segmentation weights extracted from `skyseg-ncnn-0.1.0.zip`:
- `android-app/src/main/assets/skysegsmall_sim-opt-fp16.param` (29 KB)
- `android-app/src/main/assets/skysegsmall_sim-opt-fp16.bin` (2.2 MB)
- Attribution & original source: `third_party/skyseg-ncnn/`

## What's Included
1. `android-app/src/main/cpp/skyseg_jni.cpp` + `CMakeLists.txt`
   - Exact preprocessing from `skyseg-ncnn.cpp.in`: `384x384` RGB, ImageNet mean/norm, input `"input.1"`, output `"1959"`, 4 threads, safe CPU fallback if Vulkan fails.
2. `android-app/src/main/kotlin/com/muse/starfieldstacker/NcnnSkySemanticSegmenter.kt`
   - Copies model assets into `filesDir/skyseg_ncnn/` on first use.
   - Safe `try/catch (UnsatisfiedLinkError)` so the APK still runs cleanly with the Rust hybrid pipeline (DP + Motion + Guided Filter) if `libskyseg_ncnn.so` is not yet compiled.
3. `scripts/build_skyseg_ncnn_android.sh`
   - Downloads the official `Tencent/ncnn` Android Vulkan release in CI and compiles `libskyseg_ncnn.so` for `arm64-v8a`.

## Enabling `libskyseg_ncnn.so` in GitHub Actions
Add this step before `./gradlew :android-app:assembleDebug` in `.github/workflows/build-starstack-apk.yml`:
```yaml
- name: Build optional skyseg_ncnn native library
  run: |
    chmod +x "${{ env.PROJECT_DIR }}/scripts/build_skyseg_ncnn_android.sh"
    bash "${{ env.PROJECT_DIR }}/scripts/build_skyseg_ncnn_android.sh" \
      "${{ env.ANDROID_NDK_HOME }}" \
      "${{ env.PROJECT_DIR }}/android-app/build/generated/jniLibs/arm64-v8a"
```
(Optional: pass `|| true` to keep APK builds green if downloading `ncnn` fails.)
