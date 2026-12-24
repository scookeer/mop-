# FITS 有效像素掩码接入审计（R7）

## 结论

当前代码已经具备 FITS 解码器原型，并在 `ProxyBuilder::accum` 与 `stage_sample` 对非有限 RGB/权重做了防污染保护；但这不等于完整的有效像素掩码。现有 `LinearSource::read_band` 只输出 RGB 三个平面，没有输出有效性平面，因此 FITS `BLANK` 与浮点 NaN 的空间位置会在数据源接口处丢失。

## 已确认的调用链

1. `LinearSource::read_band(y0, y1, R, G, B)` 是线性帧源的统一读带接口。
2. 检测阶段在 `rust/src/linear.rs` 中通过 `ProxyBuilder::add_band` 构造代理图。
3. `ProxyBuilder::accum` 当前跳过非有限 RGB，但 `acc_w` 只表示代理像素是否收到有效贡献，不会保留原始无效区域的精确空间掩码。
4. `ProxyBuilder::finish` 生成 `gray` 后，调用 `detector::detect` 与 `quality::measure`。两者目前没有 mask 参数。
5. 精修阶段 `detector::refine_stars` 同样没有 mask 参数。
6. 对齐后的重采样进入 `stage_sample`。该函数跳过非有限样本，但没有显式的插值有效覆盖率/掩码传播。

## 为什么不能只增加一个 `valid_mask` 字段

仅在 `Proxy` 增加掩码还不够。至少需要同步修改：

- `LinearSource`：读带接口返回 RGB + validity；
- 各帧源：DNG、ARGB、临时线性帧、混合帧源实现一致语义；
- `ProxyBuilder`：按有效覆盖权重下采样，区分无效与真实黑像素；
- `detector`：背景估计、噪声统计、连通域候选和质心精修排除无效区域；
- `quality`：噪声、FWHM、背景均匀度不把无效区域计入统计；
- 几何变换：对 RGB 与 mask 使用相同映射，明确插值邻域有效性规则；
- `stage_sample`：只有插值支持度达到阈值时才累积，并传播输出有效权重。

## 建议的接口语义

采用 `u8` mask（0=无效，255=有效），避免把 NaN 当作唯一的无效标记。读带接口新增 `out_valid: &mut [u8]`。对几何插值，计算有效邻域权重和 `support = valid_weight / total_weight`；当 support 低于明确阈值（建议先以 0.75 做可配置实验）时拒绝该输出样本，否则按有效权重重新归一化 RGB。该阈值必须通过边缘/缺洞合成测试确定，不能直接视为最终默认值。

## 必需回归测试

- 真黑像素（有效值 0）与无效像素严格区分；
- 单像素、十字形、大片矩形 BLANK 区域；
- NaN/Inf 与整数 BLANK 混合；
- 缺洞边缘附近人工星点不得产生伪星；
- 星点落在无效区时不得进入配准星表；
- 几何变换后 mask 与 RGB 坐标一致；
- 有效覆盖率不足时输出权重为零；
- 多帧中同一像素部分帧有效时，输出只由有效帧贡献；
- mask 全有效时，与旧管线结果在浮点容差内一致。

## 本轮边界

本轮是源码调用链审计和接口设计，不宣称已实现 FITS 正式导入，也没有改变生产算法。当前运行环境未提供 Cargo/Rust 编译器，因此不能对 Rust 改动进行编译或单元测试；为避免引入未经编译的跨模块接口变更，本轮没有伪造一个“已接入”的 mask 实现。
