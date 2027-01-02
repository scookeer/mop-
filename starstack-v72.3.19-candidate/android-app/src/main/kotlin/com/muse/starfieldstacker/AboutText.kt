package com.muse.starfieldstacker

/**
 * 关于页正文首行随 versionName（单一来源，禁止手写版本号）：
 * versionName 形如 "<crate>-starstack-v<app>"（build.gradle.kts 拼入），
 * 取 app 段作首行；格式不符时原样展示 versionName，不静默写死旧版。
 */
internal fun aboutTitle(versionName: String): String {
    val app = versionName.substringAfter("-starstack-v", "").trim()
    return if (app.isNotEmpty()) "星野堆栈 v$app\n\n" else "星野堆栈 $versionName\n\n"
}

internal fun aboutText(versionName: String): String = aboutTitle(versionName) + ABOUT_BODY

internal val ABOUT_TEXT: String
    get() = aboutText(BuildConfig.VERSION_NAME)

/** 关于页可点击链接单一来源 (批12: 旧版 MainActivity 另抄一份,
 *  文案改动时 indexOf<0 静默 continue, 链接悄悄失效无明示)。 */
internal val ABOUT_LINKS: List<String> = listOf(
    "https://github.com/scookeer/mop-",
    "https://github.com/BenJuan26/OpenSkyStacker",
)

/** 链接在正文中的区间; missing 为正文里找不到的链接 (调用方须明示/落日志)。 */
internal data class AboutLinkRanges(
    val ranges: List<Pair<String, IntRange>>, val missing: List<String>)

internal fun aboutLinkRanges(text: String, links: List<String> = ABOUT_LINKS): AboutLinkRanges {
    val ranges = mutableListOf<Pair<String, IntRange>>()
    val missing = mutableListOf<String>()
    for (url in links) {
        val start = text.indexOf(url)
        if (start < 0) missing += url
        else ranges += url to (start until start + url.length)
    }
    return AboutLinkRanges(ranges, missing)
}

private val ABOUT_BODY: String =
        "源码与发布页: https://github.com/scookeer/mop-\n\n" +
        "手机端星空 RAW 堆栈：同机位星野照片按星点自动对齐后多帧平均降噪，" +
        "地面保持底图不糊，天空与地面在地平线处羽化融合。v70 界面改为任务向导式：" +
        "堆栈降噪（地景/纯天空/深空）、轨迹与动态（星轨/流星/彗星/延时摄影）、全景拼接。" +
        "延时摄影为进阶版：星点对齐稳定、地面冻结合成、去闪烁，导出 MP4。" +
        "窄带 SHO/HOO 合成引擎保留在代码中，当前版本不提供入口。" +
        "支持暗场/偏置/平场校正、卫星与飞机轨迹检查、" +
        "渐变（光污染）去除、帧质量自动剔除与加权，任务中断后可从检查点续算。\n\n" +
        "输入：DNG（无压缩或无损压缩）与相机原生 RAW（NEF/CR2/CR3/ARW/RAF/ORF/RW2/PEF 等 Bayer 机型，含尼康 HE/HE*）" +
        "均可直读获得完整的线性 RAW 流程，无需先转 DNG；RAW/DNG/JPEG/PNG 可混合组堆栈 (引擎线性域归一尺寸/方向/曝光, JPG 已成像色域不可恢复)，校准帧（暗/平/偏置）同样支持相机 RAW。" +
        "富士 X-Trans、Foveon、像素偏移移、mRAW/sRAW、索尼无损中/小档暂不支持，选入后会明确报错。" +
        "JPEG/PNG 按 8 位原图观感输出，同样支持去光污染、降噪与轨迹清单。全景拼接同样接受 DNG 与相机 RAW。" +
        "v72 新增流星雨/星轨视频生成、选图分批累积+文件夹导入+格式筛选、弱流星保留 A+B 修复与新图标；v71.2 打包分享按所选格式出主文件 (此前写死 PNG16), TIFF16 导出 Deflate 无损压缩 (体积约降 35%); v71.1 新增 TIFF 输入（8/16 位、浮点、LZW/Deflate，线性/sRGB 口径自动判定+手动覆盖）与 FITS Bayer 彩色去马赛克；TIFF/FITS 须整组选入堆栈模式，不与 RAW/JPG 混组，不支持的压缩/格式明确报错。\n\n" +
        "DNG 自带的镜头暗角校正图会自动应用。\n\n" +
        "深空模式 drizzle 超分辨率 (实验功能, 默认关, 1.5×/2×, pixfrac 默认 0.7 可调): 积累端以缩小像素滴投到放大网格; 主机实测细节净增益尚未证明 (颗粒更平滑、画布更大), 且内存与临时文件压力大 (峰值约 1.3–1.7GB、临时至约 7.3GB), 帧数与亚像素抖动不足时摘要会明示收益有限。\n\n" +
        "尚未实现：独立镜头畸变校正、JPEG-XL 压缩 DNG。\n\n" +
        "完整版本历史见源码包内 CHANGELOG.md；诊断信息可在应用内导出。\n\n" +
        "工作流致敬: 「天空对齐堆栈 + 地面冻结」的合成方式借鉴了 " +
        "Windows 软件 Sequator 的 freeze ground 功能思路, 仅为功能" +
        "借鉴, 未使用其任何代码、名称或素材, 本应用为独立实现。\n\n" +
        "算法来源 (开源署名):\n" +
        "本应用的星点检测与星点对齐算法移植自 OpenSkyStacker —— 一款跨平台的" +
        "深空天文摄影堆栈软件。\n" +
        "仓库: https://github.com/BenJuan26/OpenSkyStacker\n" +
        "作者: Benjamin Schubert\n" +
        "许可证: MIT License\n\n" +
        "移植范围: libstacker 中的 StarDetector (天空背景估计 + 阈值 + 连通域" +
        "强度加权质心)、FOCAS 三角形匹配星点对齐 (边长比三角形空间 + 投票匹配 " +
        "+ 最小二乘仿射拟合 + sigma 剪除)、ImageStacker 的对齐后平均堆栈流程。\n" +
        "在此基础上增加了: 鲁棒 σ 多档灵敏度检测、二/三阶多项式细化配准、" +
        "链式对齐救援、覆盖羽化加权累加、星点密度天空蒙版与冻结地面合成、" +
        "背景梯度拉平、流星最大值融合等适配 (详见「星空堆栈」系列说明)。\n\n" +
        "完整 MIT 许可证全文见应用内置的 NOTICE.txt (assets)。\n\n" +
        "相机 RAW 解码 (开源署名):\n" +
        "本应用的相机原生 RAW 直读使用 LibRaw (0.23.0-Snapshot202611)，" +
        "以独立动态库 libsfraw.so 形式随包，许可证为 CDDL-1.0。" +
        "LibRaw 源码 vendored 于源码包 third_party/libraw，许可证全文见其 LICENSE.CDDL，" +
        "署名与说明见应用内置 NOTICE.txt。\n\n" +
        "星色校准星表 (数据署名):\n" +
        "SPCC 基础星表包为 Gaia DR3 抽取子集 (G<=11, 1247240 星)。Credit: ESA/Gaia/DPAC。" +
        "Gaia 数据为 CC BY-NC 3.0 IGO (非商业, 须署名); 商业使用须事先向 ESA 申请授权, " +
        "本应用当前为非商业用途 (含 GitHub 非商业发布), 商用授权尚未确认; 若转为收费或商用, 须先取得 ESA 授权或移除星表包。署名全文见应用内置 spcc/NOTICE-GAIA.txt。\n\n" +
        "MIT License\n\n" +
        "Copyright (c) 2017-2018 Benjamin Schubert\n\n" +
        "Permission is hereby granted, free of charge, to any person obtaining " +
        "a copy of this software and associated documentation files (the " +
        "\"Software\"), to deal in the Software without restriction, including " +
        "without limitation the rights to use, copy, modify, merge, publish, " +
        "distribute, sublicense, and/or sell copies of the Software, and to " +
        "permit persons to whom the Software is furnished to do so, subject to " +
        "the following conditions:\n\n" +
        "The above copyright notice and this permission notice shall be " +
        "included in all copies or substantial portions of the Software.\n\n" +
        "THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, " +
        "EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF " +
        "MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. " +
        "IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY " +
        "CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, " +
        "TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE " +
        "SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."
