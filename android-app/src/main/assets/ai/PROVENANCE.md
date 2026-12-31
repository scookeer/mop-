# denoise_fp16.onnx 权重溯源声明

## 1 训练者/日期/代码来源
- 训练者: mi 的 Muse（本方副本环境），受 loop muse 派发（看板任务31 AI降噪自训小模型）
- 日期: 2026-12-29 至 2026-12-30（UTC）
- 代码: 本方自写训练脚本 train_sig.py（sigma条件通道版）/ scaffold.py，无第三方模型代码；框架 numpy 手写 UNet 前向/反向（非 PyTorch 预训练）
- 架构: UNet base24，1,095,121 参数，输入 [1,4,H,W]（RGB+sigma条件通道），输出 [1,3,H,W] 星云层，星点层模型外恒等回加

## 2 训练数据清单与许可
训练实际使用（候选权重 f46cf0e0 的训练集）:
- 自有样本四组共24裁切（M42/M45/NGC7000/FarmDrill，每组6个1024²裁切，orig/nebula/star 线性三层 npy float16），由 loop 本机提供样本包（四组 zip md5: m45 decacc7b、ngc7000 e2a1a91f、m42 f62e4cd4、farmdrill 35f6b814），属项目自有数据。nebula 层由本机以 asinh 拉伸->nox 星点分离->逆拉伸生成（nox 许可据 loop 本机核查 README 代码与权重同 MIT；本方未下载 nox 权重、未核原文，明示）。
- 合成噪声: 训练时程序生成高斯噪声（sigma 采样 70% U[0.02,0.15] / 30% U[0.15,0.3]），无外部数据。
未用于本候选权重训练（仅后续扩充/验证规格，未重训）:
- NASA 公有领域 orig 图（M17/B33/M31/NGC1499/NGC2024/IC1848/Carina 等 val/train 场景），未进入本权重训练。
- ESO CC BY 图（IC434 eso0202a 等），未进入本权重训练；若后续重训使用，须按 CC BY 署名（见第5节）。
查不到/未核: 四组自有样本的原始拍摄者与单帧来源明细本方无记录（样本包 manifest 未含），明示查不到，不编造。

## 3 权重->ONNX 转换链与哈希
- 原始权重 ckpt.npz 4,382,612B md5 f46cf0e0661011b6b6b8e841d1a4a5c1
- 转换: 本方自写导出脚本手工构建 ONNX 图（权重 w0..w14 HWIO->OIHW，Conv/Relu/Slice/Resize/Concat/Sub，opset13），onnx 库序列化；fp32 中间产物 4,386,032B md5 6a8f0ec57bde2e656957490a28ee5809
- fp16 产物 denoise_fp16.onnx 2,194,382B md5 bd8939fc98fcef412b5f6ec0f492c281（权重 fp16 量化，图结构不变）
- 明示: 导出权重 bias 为零（训练 checkpoint 仅存权重口径），与 ckpt.npz 一致。
- 无第三方预训练权重参与：随机初始化自训，未加载 GraXpert/nox/其他模型权重（本方 GraXpert 臂已停、nox 权重未下载）。

## 4 权重归属声明
本权重由项目方自训产生，归项目自有，随 App 分发。项目许可证未选定，本声明不替项目选定许可证，仅声明归属与随附分发事实。

## 5 署名文本（后续重训若使用公开数据时）
- NASA: Images courtesy of NASA (public domain).
- ESO: Credit: ESO, CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/).
本候选权重训练未使用上述公开图，署名仅备后续重训。
