# 星野堆栈（StarStack）构建说明

当前基线：**v67.4.33**（versionName `6.11.22-starstack-v67.4.33`，versionCode 428，Rust crate `6.11.22`）。本版修复 FITS 输入未归一化与“关闭纯净处理时流星丢失”两处引擎问题，并新增合成序列对标回归 `tools/synthetic_bench/`。

## 目录

- `rust/`：图像引擎（`sfengine`，cdylib + rlib + `sfcli` 命令行）。Rust 侧无第三方 crate 依赖。
  - `src/camraw.rs` + `native/sfraw_shim.c`：相机 RAW 直读 FFI 封装（feature `camraw`）。
- `third_party/libraw/`：vendored LibRaw 0.23.0-Snapshot202611（CDDL-1.0，许可证文件保留；示例/文档已裁剪）。
- `android-app/`：Kotlin + Jetpack Compose 外壳，经 JNI 调用引擎。
  - `MainActivity.kt`：Activity 与业务回调；`ResultExport.kt`（保存/导出）、`MaskFiles.kt`、`MaskPaintStore.kt`、`AboutText.kt` 从中拆出。
  - `ui/`：主界面、全屏查看对比（`ResultViewer.kt`）、蒙版涂抹（`MaskPaintEditor.kt`）。
  - `StackViewModel.kt`：任务状态、进度、取消、结果。
  - `NativeEngine.kt`：JNI 门面与 Options/Result。
  - `StarStackParameterState.kt`：不可变参数状态与三档一键预设（`QuickPreset`）。
  - `RawFormatHint.kt`：相机原生 RAW 提示（纯函数，有单元测试）。
- `scripts/build_rust_android.sh`：交叉编译 arm64-v8a 引擎（默认启用 camraw，先编 libsfraw.so）。
- `scripts/build_sfraw_android.sh`：NDK clang++ 编 arm64 `libsfraw.so`（LibRaw + shim，静态 STL，16KB 页对齐）。
- `scripts/baseline.sh`：输出 md5 基线冻结/比对。
- `docs/`：近期升级记录与测试说明；`docs/archive/`：v66 及更早的历史材料；`CHANGELOG.md`：版本索引；`ROADMAP.md`：未实现功能清单。
- `.github/workflows/engine-tests.yml`：主机端 debug `cargo test`（不需要 Android SDK）。
- `benchmarks/`、`tools/astro_benchmark.py`：外部数据集清单、跑测元数据模板与图像指标筛查工具，支持可选 rawpy 的相机 RAW 解码，见 `docs/EXTERNAL_BENCHMARK.md`。

## 构建

需要：JDK 17、Android SDK 35、Android NDK、Gradle（工程未带 Wrapper）、Rust + `aarch64-linux-android` target。

```bash
cargo test --manifest-path rust/Cargo.toml        # 引擎测试（主机即可跑；debug 模式带溢出检查）
cargo test --manifest-path rust/Cargo.toml --release --features camraw  # 含相机 RAW 直读（需系统 C++ 编译器与 zlib，build.rs 编 vendored LibRaw 静态链入）
cargo build --manifest-path rust/Cargo.toml --features devtools   # 另含开发/验收工具 sfcli gates 等
# 主机 sfcli 相机 RAW: cargo run --release --features camraw --bin sfcli -- raw-check <file>
gradle :android-app:assembleDebug                  # preBuild 会先构建 Rust 引擎
gradle :android-app:testDebugUnitTest              # Kotlin 单元测试
```

发布签名通过环境变量提供（不进仓库）：`STARSTACK_KEYSTORE`、`STARSTACK_KEYSTORE_PASSWORD`、
`STARSTACK_KEY_ALIAS`、`STARSTACK_KEY_PASSWORD`。四个都设置时 `assembleRelease` 才会使用发布签名。

R8 默认**关闭**。需要时用 `-PenableR8=true`，keep 规则见 `android-app/proguard-rules.pro`
（引擎经 JNI 按名字回调 `onProgress`、导出 native 方法，规则漏了会运行时崩溃，开启后必须真机完整跑一趟）。

## 验证状态（如实）

| 项目 | 状态 |
|---|---|
| 相机 RAW 直读（七家 28 样本） | v67.4.25 主机实测：20 张 Bayer 进管线、8 张明确拒绝；黑电平兜底 GFX 64 / Pentax DNG 65 / X-T5 1020，其余与原型一致 |
| Small Tree NEF 地景 + DNG 回归锚 | v67.4.28 主机实测：NEF 地景 9/10、纯天空 4/4，产物 md5 与此前一致；frames66 前 3 帧因 corr_grid 默认改回关闭换新锚 `b38f81b8f54cf9f36fb14fb29a1eafbb`（旧锚 `2db15128…` 需显式 `corr_grid=1`） |
| 解码缓存/检查点空间判定 | v67.4.27 主机实测：缓存预留 768→256 MiB（10 张 NEF 门槛 2,218 MiB，实测峰值 1,846 MiB）；检查点另需约 100 B/px 单独判定，tmpfs 三档（充足/中等/极小）产物 md5 均不变、判定摘要正确 |
| HE/HE* 解码内存 | 主机实测：单帧峰值 RSS 约 508MB，4 线程并发请求峰值约 577MB（解码串行，不叠加） |
| arm64 libsfraw.so / libsfengine.so | 主机 NDK 交叉编译 + readelf 核依赖与 16KB 页对齐（见交付报告） |
| Rust `cargo test --release`（默认 + `--features camraw`） | v67.4.28 主机实测通过：两档均 187 单元 + 11 集成（新增校准内存估算单测） |
| v67.4.33 主机 `cargo test --release`（默认特性） | 217 单元 + 11 集成通过（含新增 FITS 归一化单测）；这是该研究包首次在带 Cargo 的环境里编译运行 FITS 原型代码 |
| v67.4.33 合成序列对标 `tools/synthetic_bench/check.py` | 深空/地景/流星/星轨四类各 20 帧，ALL CHECKS PASSED（见 benchmarks/SYNTHETIC_CROSSCHECK_V67.4.33.md）；非真实数据 |
| Kotlin 改动 | 主机 kotlinc 语法层检查（无 Compose/AndroidX 依赖时如实注明）；Gradle 全构建未做 |
| 真机（Xiaomi 17）功能回归 | v67.4.22 已真机运行（原生库加载）；v67.4.28 真机、竖拍方向、校准帧真机**未验证** |

Rust `target/` 目录体积很大，打包源码时请排除。


## v68.0 对标研究准备包

- 外部数据集入口与授权边界：`benchmarks/datasets.json`。
- 软件输出统一记录模板：`benchmarks/run_metadata_template.json`。
- 输出图像指标筛查：`tools/astro_benchmark.py`（支持常见 JPG/PNG/TIFF 与 2D/RGB FITS；需安装 requirements）。
- Python 自测：`python -m unittest discover -s tools -p 'test_*.py' -v`（本次 12/12 通过）。
- 参考算法 CLI：`python tools/reference_stack.py --input frame01.tif frame02.tif --method sigma_clip --output reference.tif`；输入必须已配准且处于线性域。
- 参考校准函数要求 master dark 已扣除 bias，master flat 已完成 bias/dark-flat 校正，避免重复扣除。
- 当前环境未提供 Rust/Cargo、Android SDK/NDK、Windows 或专业桌面软件，因此此研究包没有声称 Rust / APK 已编译，也没有声称已完成桌面软件实跑。
