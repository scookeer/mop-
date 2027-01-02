# R27 真实天文数据集登记与验收边界

核查日期：2026-12-19。此文件记录公开来源、页面明确给出的数据属性与许可边界。**登记不等于已下载、已解码或已跑过 StarStack。**原始数据不进入 StarStack 源码 ZIP；每次本地实验应使用 `tools/dataset_audit.py` 生成文件 SHA-256 清单，再填写 `run_metadata_template.json`。

## 可优先用于真实堆栈的深空 FITS

### Nocturne Seestar sample data

- 来源：<https://nocturneastro.com/sample-data.html>
- 许可：CC BY 4.0，需署名 Nocturne（nocturneastro.com）。页面说明提供 8 个目标、总积分 6 小时 27 分钟；每个目标提供已堆栈 master 和原始 subframes。原始 subframes 才用于 StarStack 堆栈测试，master 仅作参考终点。
- 目标明细、帧数、曝光、尺寸和 Google Drive 地址见 `datasets.json` 的 `nocturne-seestar-fits.source_items`。
- 帧数注意：IC 1805 的 master 标注 331 帧而下载目录标注 420 帧；Sh2-108 的 master 标注 238 帧而目录标注 253 帧。测试必须保留目录全部文件并重新统计，不能把 master 的 accepted-frame count 当作源帧数。
- 适用：FITS 读取、星点检测、配准、帧质量评估、积分、与作者 master 做定性/统计对照。
- 不适用：DSLR Bayer RAW 解码、相机暗场/平场匹配、地景天空分离。
- R27 环境限制：已核验网页与许可、提取公开下载链接；本轮执行环境无法连接外部下载主机，因此未下载文件，未生成真实图像指标。

## DSLR / RAW 参考数据

### Siril 官方 M27 实战数据

- 来源：<https://siril.us/practicalcases/>
- 页面说明：M27 数据集约 1.8 GB，来自 Canon 60D DSLR、Astronomik CLS 滤镜、250 mm 口径、1000 mm 焦距系统；页面提供实际案例数据下载。
- 许可边界：页面提供作者署名，但未在所核查页面明确授予整包再分发许可。只建议本地评测，除非另行确认授权；不得打包进 StarStack 源码。
- 适用：优先作为 DSLR RAW / 参考处理链路候选。下载后先检查实际文件格式、帧数、校准帧和元数据，不预设所有文件都是 RAW。

### ESO Science Archive

- 来源：<https://www.eso.org/public/science/archive/>；程序化访问说明见 ESO Archive FAQ。
- 许可：ESO 数据保留 ESO 版权，按 CC BY 4.0 分发，使用时需保留来源和致谢。
- 适用：FITS 解析、科学相机图像、校准数据和元数据兼容性测试。
- 限制：专业观测仪器数据不能替代 DSLR 星野/地景/星轨相机序列；部分科学数据有通常约一年的专有期。

## 流星与星轨的真实数据缺口

- IMO Video Meteor Network 公共描述包含逐帧位置/亮度、叠加图和短动画，但不是一套小型、带逐帧标签的 DSLR RAW 连拍序列。它适合轨迹/事件参考，不足以直接验收消费级相机流星堆栈。
- 当前已登记的星轨 streak tiles 只能用于线状目标检测，不是完整多帧星轨堆栈数据。需要同一相机连续拍摄的完整帧序列，才可测星轨连续性、断线、亮度均匀性和地景稳定性。
- 目前没有把合成图、单张成片或检测小图冒充真实端到端序列。

## R27 验收协议

1. 下载后先保留原始压缩包，记录来源 URL、许可、下载日期、压缩包 SHA-256。
2. 解压后逐文件记录名称、扩展名、大小和 SHA-256；不改写源文件。
3. 统计真实帧数、分辨率、位深、曝光/ISO/相机元数据；区分源帧数与软件最终接受帧数。
4. 使用同一批原始帧、同一裁切和相同输出位深运行 StarStack 与参考软件；校准帧配对规则、注册模型、积分方法、拒绝参数、归一化和后期处理分别记录。
5. 先比较线性结果：星点匹配率/重投影误差、FWHM、背景噪声、背景梯度、星点保留率、坏像素比例、有效覆盖率；之后才比较拉伸后的视觉结果。
6. 对每套数据保存软件版本、全部参数、运行耗时、峰值内存、输出 SHA-256 和失败日志。不能只凭最终 JPEG 主观观感判定堆栈核心质量。

## 当前状态

R27 完成公开来源核验、许可边界整理、Nocturne 八目标明细登记，以及本地文件审计工具。**真实源帧下载、StarStack 实际处理、Siril/StarFans 同源对照仍未执行。**原因是当前容器无外网 DNS/下载连通性，且无桌面软件运行环境；不能把“找到了数据链接”写成“跑完了真实数据测试”。

### 本地审计命令

从仓库根目录执行（对每个源文件重复 `--input`）：

```bash
python tools/dataset_audit.py \
  --dataset nocturne-seestar-fits \
  --input /data/target/frame_0001.fit \
  --input /data/target/frame_0002.fit \
  --software "StarStack benchmark R27" \
  --settings '{"registration":"star_catalog","integration":"sigma_clip","linear_output":true}' \
  --output benchmarks/runs/nocturne-m8-audit.json
```

该命令只生成来源与文件指纹记录，不会修改源文件，也不会自动下载数据或执行堆栈。完整图像处理参数仍需同时保存在运行报告中。
