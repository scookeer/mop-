# Compose migration status

## v36.56: Compose becomes the active screen host
- `MainActivity` now uses `ComponentActivity.setContent` and displays `StarStackComposeScreen`; the legacy `ScrollView` is no longer attached to the Activity window.
- Connected photo picking, all three stack modes, horizon control, common and advanced options, calibration-frame selection/clearing, exclusion-zone editor, start/cancel, task progress, result preview, save, share, recommended settings, about, and diagnostics callbacks.
- Added Activity-to-Compose state projection for selected photos, parameters, calibration/exclusion summaries, task state, progress, preview, and save/share availability.
- The existing View objects are retained temporarily as a non-rendered compatibility adapter because the mature pipeline still reads its option values. They are not the visible UI. Removing this adapter and moving the parameter model into a pure Kotlin state holder is a follow-up cleanup phase.
- Rust sources, JNI facade, `NativeEngine.Options` mapping, and the image-stacking pipeline were not intentionally changed.
- Version advanced to `versionCode 56`, `versionName 3.2.2-compose-ui`.

## Validation status
- Source-level wiring and archive layout checked.
- This environment does not have the Android SDK/NDK or a Gradle executable, and the project has no Gradle Wrapper. Therefore a local APK build was not possible in this session.
- GitHub Actions build and Xiaomi 17 installation/functional testing are still required. Do not treat this source checkpoint as device-verified.

## Remaining Compose work
- Move the remaining option values out of detached legacy View objects into a dedicated immutable parameter state model.
- Rebuild the sky-mask preview as a native Compose image area.
- Replace remaining legacy AlertDialogs with Compose dialogs where practical.
- Add automated UI/state tests and verify rotation/process recreation behavior.


## v36.57: immutable parameter state foundation
- Added `StarStackParameterState`, an immutable Kotlin parameter snapshot for mode, horizon, boolean options, and choice options.
- Compose callbacks now update this state model; the processing pipeline builds `NativeEngine.Options` from the model rather than reading detached CheckBox/Spinner values.
- The legacy View widgets remain as a temporary mirror for existing mask-preview and peripheral compatibility code. Their values are no longer the source of truth for stack execution.
- Recommended settings now update the parameter model first and then refresh the compatibility mirror.
- Rust/JNI sources and native image-processing algorithms remain unchanged.

## v36.57 validation status
- Source-level edits and ZIP structure checks are required before delivery.
- Android Gradle compilation and Xiaomi 17 runtime verification have not been performed in this environment.


## v36.58: Compose sky-mask preview and parameter isolation
- Added a Compose-native sky-mask preview image and explanatory status text to the landscape stack section. The bitmap produced by the existing Rust-backed mask renderer is now published into Compose state instead of being displayed by the detached legacy ImageView.
- Removed the initial parameter snapshot from legacy CheckBox/Spinner/RadioButton/SeekBar values. `StarStackParameterState` now initializes from its Kotlin defaults, and Compose callbacks update it directly.
- Removed the parameter mirror writes back into detached legacy widgets. The stack pipeline continues to build `NativeEngine.Options` from `StarStackParameterState`; Rust/JNI processing and mask generation algorithms are unchanged.
- The remaining legacy View tree is still constructed for peripheral compatibility, including some status/dialog and mask-estimation helpers. This is an incremental migration, not a claim that all View code has been deleted.
- Version advanced to `versionCode 58`, `versionName 3.2.4-compose-mask-preview`.

## v36.58 validation status
- Source-level checks and ZIP integrity checks are required before delivery.
- Android Gradle compilation and Xiaomi 17 verification have not been run in this environment. GitHub Actions and device validation remain required.


## v36.59: Compose 主界面完整接管
- 删除 MainActivity 中整套旧主界面 View 树构建代码；Activity 不再创建旧的 RadioGroup、CheckBox、Spinner、SeekBar、主界面按钮、进度条或 ImageView。
- 选图摘要、预检信息、原生库状态、蒙版预览、堆栈状态/进度、结果预览、保存/分享可用状态、校正帧摘要与排除区摘要统一投影到 Compose UI state。
- 堆栈任务状态回调不再更新旧 View 控件，直接更新 Compose 状态；NativeEngine.Options 仍由 StarStackParameterState 映射。
- Compose 控件继续直接调用选图、参数变更、校正帧选择、排除区编辑、开始/取消、保存、分享、推荐设置、关于和诊断业务回调；手动排除区编辑器也迁入 Compose Dialog，支持点选、调节半径、撤销与清空。
- 保留 Android 系统文件选择器、系统分享，以及诊断/关于信息弹窗作为 Activity 层系统交互；它们不再承担主界面布局或堆栈参数状态来源。
- Rust/JNI、NativeEngine 和图像堆栈实现未作修改。

## v36.59 validation status
- Source-level structural checks and ZIP integrity checks are performed before delivery.
- This environment has Java 21 but no Gradle executable or Android SDK/NDK; no local Android APK build can be claimed. GitHub Actions build and Xiaomi 17 installation/functional regression are still required.
