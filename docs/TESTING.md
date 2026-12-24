# 测试与基线（阶段 0）

## 自动测试（主机，无需外部数据）
```bash
cargo test --manifest-path rust/Cargo.toml --lib --tests
```
- 库内单元测试：检测器边界、`quality`、FITS 头与字节序、色度增益表、双三次权重。
- `rust/tests/synthetic.rs` 合成星场（固定种子，已知答案）：
  1. 检测器：亮星召回率 ≥ 90%，位置误差中位数 < 0.5 px，无大量误检。
  2. 对齐器：恢复已知旋转+缩放+平移，残差中位数 < 0.3 px、P90 < 1.0 px，并通过验收门。
  3. 对齐器：两组无关星表不得被接受。
  4. 帧质量：星点宽度估计随模糊单调，且 σ 加倍时比值 > 1.6（否则剔帧阈值形同虚设）。
  5. 帧质量：端到端识别云遮帧与糊帧。

CI（`.github/workflows/ci.yml`）在每次提交跑上述测试，并做 Android 目标的 `cargo check`。

> 这些测试写于无法编译运行的环境，**首次运行若有红灯，先判断是测试口径写错还是引擎真有问题**；失败信息里带了实测数字。

## 输出基线（重构前先冻结）
```bash
cargo build --release --bin sfcli --manifest-path rust/Cargo.toml
scripts/baseline.sh record my66.spec run66     # 记录当前输出 md5
# ... 做任何重构 ...
scripts/baseline.sh check  my66.spec run66     # 必须 OK, 否则逐字节不一致
```
基线存放在 `baselines/`，建议把 md5 文件提交进仓库（样片本身不进仓库）。

## 可复现构建
- NDK：`gradle -PndkVersion=<已安装版本> :android-app:assembleDebug`。
- Rust：建议在 CI 日志里记录 `rustc --version`，确认后再加 `rust-toolchain.toml` 固定。


## v36.60 DNG 输入边界回归

`cargo test --manifest-path rust/Cargo.toml --lib --tests` 还会覆盖：
- TIFF IFD 目录表截断与外部字段偏移越界；
- 空/短/非 TIFF 输入；
- 截断的无损 JPEG SOF 段；
- 已有 GainMap OpcodeList 正常解析与截断列表容错。

这些测试验证损坏输入应被拒绝，不改变有效 DNG 的 Bayer 解码路径。

Android 内存预算策略单测由以下任务执行：
```bash
gradle :android-app:testDebugUnitTest -PndkVersion=26.3.11579264
```
覆盖常规尺寸保持自动并行、高像素内存压力降并发、极低可用内存回退单 worker，以及非法尺寸不覆盖默认策略。


## v36.61 对齐器边界回归

新增 `aligner` 单测覆盖：残差数组短于星对数组时安全截断、空残差数组返回空结果、NaN/无穷残差不作为内点。另需通过既有合成星场测试，确认旋转/缩放/平移恢复精度和错误星表拒绝能力未退化。

## v37.0 ARGB 输入边界回归

新增 `engine8` 测试覆盖：负数及越界帧索引、ARGB 临时帧字节长度不匹配、有效 ARGB 小端像素解码，以及 8 位堆栈入口拒绝非法尺寸。应与既有 v36.60 DNG、v36.61 对齐器和合成星场测试一起运行。

## v41.0 ARGB 暂存原子写入回归

Android 单元测试 `AtomicFrameWriteTest` 覆盖：
- 写入回调中途抛出 IOException 时，旧目标文件内容不变且 `.part` 临时文件被清理；
- 写入长度正确时，正式目标被新文件替换；
- 实际长度与声明长度不一致时，不替换旧目标并清理临时文件；
- 中断留下的帧/校准帧 `.part` 文件可被孤立文件清理逻辑识别。

执行：
```bash
gradle :android-app:testDebugUnitTest -PndkVersion=26.3.11579264
```
