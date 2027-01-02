package com.muse.starfieldstacker

import java.util.Locale

/**
 * v70 第②期向导逻辑 (纯函数, 可单测): 模式入口、最近使用、选图合并、体检芯片。
 * 不碰引擎: workflowId 不重编号 (地景0/纯天空1/星轨2/流星3/全景4/窄带5隐藏/彗星6/延时7);
 * 纯天空与深空同为 workflowId=1, 只差既有 tone_deepsky 档位
 * (深空=开, 与 v68 深空档默认一致; 纯天空=关, 普通调性), 下发键与语义不变。
 */
enum class StackModeEntry(
    val id: String,
    val title: String,
    val description: String,
    val workflowId: Int,
    /** 进入该入口时 tone_deepsky 的目标值; null=不触碰现有档位。 */
    val toneDeepsky: Boolean?,
    val group: Group
) {
    LANDSCAPE("landscape", "地景堆栈", "天空按星点对齐、地面冻结，适合带山脊树木的银河。", 0, null, Group.STACK),
    SKY("sky", "纯天空堆栈", "全图星点对齐、普通调性，适合银河与星野特写。", 1, false, Group.STACK),
    DEEPSKY("deepsky", "深空堆栈", "纯天空对齐加深空调性拉伸弱星云，高级含主暗场、SPCC 与 drizzle。", 1, true, Group.STACK),
    TRAILS("trails", "星轨堆栈", "不做星点对齐，逐帧融合出星星划过的轨迹。", 2, null, Group.TRAIL),
    METEOR("meteor", "流星摄影", "天空对齐并强制保留流星，飞机尾迹也会一并保留。", 3, null, Group.TRAIL),
    COMET("comet", "彗星双栈", "星空与彗星双栈合成，彗核自动定位，蒙版半径自动（短边 5%）不可调。", 6, null, Group.TRAIL),
    TIMELAPSE("timelapse", "延时摄影", "星点对齐稳像、地面冻结、去闪烁，逐帧合成延时视频。", 7, null, Group.TRAIL),
    PANORAMA("panorama", "全景拼接", "选 2～12 张同相机同焦距照片，按星星对齐拼成大图。", 4, null, Group.PANORAMA);

    enum class Group { STACK, TRAIL, PANORAMA }

    companion object {
        fun fromId(id: String): StackModeEntry? = entries.firstOrNull { it.id == id }

        /** 当前参数对应的入口: 纯天空/深空按 tone_deepsky 档位区分, 其余按 workflowId。 */
        fun fromParameterState(state: StarStackParameterState): StackModeEntry =
            when (PhotographyMode.fromWorkflowId(state.mode)) {
                PhotographyMode.LANDSCAPE -> LANDSCAPE
                PhotographyMode.SKY ->
                    if (state.options["tone_deepsky"] ?: true) DEEPSKY else SKY
                PhotographyMode.TRAILS -> TRAILS
                PhotographyMode.METEOR -> METEOR
                PhotographyMode.PANORAMA -> PANORAMA
                PhotographyMode.COMET -> COMET
                PhotographyMode.TIMELAPSE -> TIMELAPSE
                PhotographyMode.NARROWBAND -> LANDSCAPE // fromWorkflowId 已回退, 不可达
            }

        /**
         * 把入口应用到参数: 只改 mode 与 (纯天空/深空的) tone_deepsky 档位,
         * 流星强制 meteor=true 与既有口径一致; 其余参数原样保留不静默清。
         * v70 第④期全景并入骨架: 全景同样写 mode=4 (workflowId 不变),
         * 与其它入口共用选图/向导/结果/历史; 引擎仍走 job=pano 下发,
         * 堆栈参数对全景不生效 (参数页明示, 不假装作用)。
         * 延时摄影同骨架: 写 mode=7 进向导, 堆栈参数不作用于延时
         * (延时参数走 tl_* 键, 参数页明示), 已选照片原样保留。
         */
        fun applyTo(entry: StackModeEntry, state: StarStackParameterState): StarStackParameterState {
            var options = state.options
            entry.toneDeepsky?.let { options = options + ("tone_deepsky" to it) }
            if (entry == METEOR) options = options + ("meteor" to true)
            return state.copy(mode = entry.workflowId, options = options).sanitized()
        }
    }
}

/** 最近使用入口: 新选置顶、去重、截断; 未知 id (旧版残留) 丢弃。 */
object RecentModeEntries {
    const val MAX = 4

    fun updated(current: List<String>, entryId: String): List<String> =
        (listOf(entryId) + current.filter { it != entryId })
            .filter { StackModeEntry.fromId(it) != null }
            .take(MAX)

    fun decode(raw: String?): List<String> =
        raw.orEmpty().split(",").map { it.trim() }
            .filter { StackModeEntry.fromId(it) != null }
            .distinct().take(MAX)

    fun encode(entries: List<String>): String = entries.joinToString(",")
}

/** 选图追加合并结果 (按 URI 字符串去重, 保持原顺序, 新图接在末尾)。 */
data class SelectionAppendResult(
    val merged: List<String>,
    val added: Int,
    val skippedDuplicates: Int
)

object SelectionMerge {
    fun append(existing: List<String>, picked: List<String>): SelectionAppendResult {
        val seen = existing.toMutableSet()
        val merged = existing.toMutableList()
        var added = 0
        var skipped = 0
        for (uri in picked) {
            if (seen.add(uri)) { merged.add(uri); added++ } else skipped++
        }
        return SelectionAppendResult(merged, added, skipped)
    }

    /**
     * TIFF/FITS 整组校验 (跨批累积后同样生效): 组内含 FITS 则须全为
     * FITS, 含 TIFF 则须全为 TIFF。返回拦截文案, 合法返回 null。
     * 按文件名扩展名判定 (与 StackViewModel 分发口径一致)。
     */
    fun mixedGroupError(names: List<String>): String? {
        fun kind(name: String): Int {
            val ext = name.substringAfterLast('.', "").lowercase()
            return when (ext) {
                "fit", "fits", "fts" -> 1
                "tif", "tiff" -> 2
                else -> 0
            }
        }
        val kinds = names.map { kind(it) }.toSet()
        return when {
            1 in kinds && kinds.size > 1 ->
                "FITS 须整组使用，不能与 RAW/JPEG/PNG/TIFF 混合；本批未加入，请分组处理。"
            2 in kinds && kinds.size > 1 ->
                "TIFF 须整组使用，不能与 RAW/JPEG/PNG/FITS 混合；本批未加入，请分组处理。"
            else -> null
        }
    }

    /** 单删: 下标越界返回原列表 (调用方据此不做失效处理)。 */
    fun removeAt(existing: List<String>, index: Int): List<String> =
        if (index in existing.indices) existing.filterIndexed { i, _ -> i != index } else existing
}

/**
 * 选图格式筛选 (JPG+DNG 混拍只选一种): 按文件名扩展名判定,
 * 不依赖 MIME (小米上 DNG 的 MIME 可能报 octet-stream, 按 MIME
 * 筛会把 DNG 筛没)。filter: 0全部 1JPG 2DNG 3RAW(含DNG) 4TIFF 5FITS。
 */
object PhotoFormatFilter {
    val LABELS = listOf("全部", "JPG", "DNG", "RAW", "TIFF", "FITS")
    private val RAW_EXT = setOf(
        "dng", "arw", "nef", "cr2", "cr3", "raf", "orf", "rw2", "pef")
    private val PHOTO_EXT = RAW_EXT + setOf(
        "jpg", "jpeg", "png", "tif", "tiff", "fit", "fits", "fts")

    fun extOf(name: String): String =
        name.substringAfterLast('.', "").lowercase()

    fun isPhoto(name: String): Boolean = extOf(name) in PHOTO_EXT

    fun matches(name: String, filter: Int): Boolean {
        val ext = extOf(name)
        return when (filter) {
            1 -> ext == "jpg" || ext == "jpeg"
            2 -> ext == "dng"
            3 -> ext in RAW_EXT
            4 -> ext == "tif" || ext == "tiff"
            5 -> ext == "fit" || ext == "fits" || ext == "fts"
            else -> true
        }
    }

    /** 文件夹导入过滤结果: 保留/非照片跳过/格式筛掉 分开计数明示。 */
    data class FolderFilterResult(
        val kept: List<String>, val skippedNonPhoto: Int, val filteredOut: Int)

    fun filterFolder(names: List<String>, filter: Int): FolderFilterResult {
        val kept = ArrayList<String>()
        var nonPhoto = 0
        var filtered = 0
        for (name in names) {
            when {
                !isPhoto(name) -> nonPhoto++
                !matches(name, filter) -> filtered++
                else -> kept.add(name)
            }
        }
        return FolderFilterResult(kept, nonPhoto, filtered)
    }
}

/**
 * 大批量选图空间估算 (纯逻辑): 纯 JPG/PNG 组每帧解码为 packed ARGB
 * 落缓存 (长边封顶 maxDim), 张数大时该项随张数线性增长——旧体检
 * estTemp 固定约 600MB 不随张数, 200 张 3000×2000 实际 argb 缓存
 * 约 4.8GB 却显示远小于此, 且纯 JPG 分支启动前无空间预检, 写到
 * 中途才以通用 IO 错误失败。本估算供体检芯片与启动预检同口径。
 */
object SelectionSpaceEstimate {
    /** 单帧封顶后 ARGB 字节 (保持宽高比, 与 decodeSampled 精确缩放同口径)。 */
    fun argbBytes(width: Int, height: Int, maxDim: Int): Long {
        if (width <= 0 || height <= 0 || maxDim <= 0) return 0L
        val long = maxOf(width, height)
        val (w, h) = if (long <= maxDim) width to height else {
            val scale = maxDim.toDouble() / long
            maxOf(1, Math.round(width * scale).toInt()) to
                maxOf(1, Math.round(height * scale).toInt())
        }
        return w.toLong() * h.toLong() * 4L
    }

    /**
     * 整组预计缓存: 已知尺寸逐帧 argb 之和, 未知尺寸按已知均值外推
     * (全未知返回 0 = 无法估算, 调用方明示不编造); 再加画布临时
     * (多数帧封顶尺寸 ×64B/px, 与引擎空间预检同口径)。
     */
    fun estimateBytes(dimensions: List<Pair<Int, Int>>, count: Int, maxDim: Int): Long {
        val known = dimensions.filter { it.first > 0 && it.second > 0 }
        if (known.isEmpty() || count <= 0) return 0L
        val perFrame = known.map { argbBytes(it.first, it.second, maxDim) }
        val avg = perFrame.sum() / perFrame.size
        val argbTotal = perFrame.sum() + avg * (count - known.size).coerceAtLeast(0)
        val canvas = known.groupingBy { it }.eachCount().entries
            .maxWithOrNull(compareBy({ it.value }, { it.key.first.toLong() * it.key.second }))!!.key
        val canvasPx = argbBytes(canvas.first, canvas.second, maxDim) / 4L
        return argbTotal + canvasPx * 64L
    }
}

/** 体检芯片: 一项一芯片, 警告异色, 不再拼一段文本。 */
data class PreflightChip(val label: String, val value: String, val warning: Boolean = false)

/** 体检原始统计 (MainActivity 后台采集, 本对象只做口径与文案)。 */
data class PreflightStats(
    val count: Int,
    val totalBytes: Long = 0L,
    val knownSizeCount: Int = 0,
    val needBytes: Long = 0L,
    val freeBytes: Long = 0L,
    val estMinutes: Double = 0.0,
    /** 已知尺寸 (宽 to 高) 列表, 读不到尺寸的帧不计入。 */
    val dimensions: List<Pair<Int, Int>> = emptyList(),
    val spanMinutes: Double? = null,
    val medianGapSeconds: Double? = null,
    val badGapCount: Int = 0,
    val missingTimeCount: Int = 0
)

object PreflightChips {
    fun formatBytes(b: Long): String = when {
        b >= 1024L * 1024L * 1024L ->
            String.format(Locale.US, "%.1f GB", b / (1024.0 * 1024.0 * 1024.0))
        b >= 1024L * 1024L -> String.format(Locale.US, "%d MB", b / (1024L * 1024L))
        b > 0L -> String.format(Locale.US, "%d KB", maxOf(1L, b / 1024L))
        else -> "未知"
    }

    /**
     * panorama=true 时按全景口径: 张数须 2～12 (2～3 张合法, 不按堆栈
     * <4 警告), 间隔/缓存/预计耗时是堆栈口径不显示, 不拿来误导全景。
     */
    fun build(
        stats: PreflightStats, panorama: Boolean = false, timelapse: Boolean = false
    ): List<PreflightChip> {
        val chips = ArrayList<PreflightChip>()
        chips += if (timelapse) {
            // 延时口径: 4~600 张合法 (帧数上限明示), 不按堆栈 <4 警告冒充。
            val ok = stats.count in TimelapseRules.MIN_FRAMES..TimelapseRules.MAX_FRAMES
            PreflightChip(
                "张数",
                if (ok) "${stats.count} 张"
                else "${stats.count} 张（需 ${TimelapseRules.MIN_FRAMES}～${TimelapseRules.MAX_FRAMES} 张）",
                warning = !ok
            )
        } else if (panorama) {
            PreflightChip(
                "张数",
                if (stats.count in PanoRules.MIN_FRAMES..PanoRules.MAX_FRAMES)
                    "${stats.count} 张" else "${stats.count} 张（需 2～12 张）",
                warning = stats.count !in PanoRules.MIN_FRAMES..PanoRules.MAX_FRAMES
            )
        } else {
            PreflightChip(
                "张数", "${stats.count} 张",
                warning = stats.count < 4 // <2 不能开始; <4 纯净降噪截断平均无法执行
            )
        }
        // 尺寸 / 混组: 横竖互换视为横竖混组 (引擎自动旋转), 其余多尺寸为混组警告。
        val dims = stats.dimensions.filter { it.first > 0 && it.second > 0 }
        if (dims.isEmpty()) {
            chips += PreflightChip("尺寸", "待引擎读取")
        } else {
            val distinct = dims.distinct()
            val normalized = dims.map { maxOf(it.first, it.second) to minOf(it.first, it.second) }.distinct()
            val orientations = dims.map { it.first >= it.second }.distinct()
            when {
                distinct.size == 1 ->
                    chips += PreflightChip("尺寸", "${distinct[0].first}×${distinct[0].second}")
                normalized.size == 1 && orientations.size > 1 ->
                    chips += PreflightChip("混组", "横竖混组 ${normalized[0].first}×${normalized[0].second}（自动旋转）")
                else ->
                    chips += PreflightChip("混组", "${normalized.size} 种尺寸", warning = true)
            }
            if (dims.size < stats.count) {
                chips += PreflightChip("尺寸未知", "${stats.count - dims.size} 张")
            }
        }
        if (stats.knownSizeCount > 0) {
            chips += PreflightChip("体积", "共约 ${formatBytes(stats.totalBytes)}")
        }
        // 间隔: 典型间隔 + 跨度; 明显偏长处数单独警告芯片。全景不看间隔;
        // 延时看间隔 (漏拍会让视频跳一格), 但缓存/耗时是堆栈口径不显示。
        if (!panorama) {
        val gap = stats.medianGapSeconds
        val span = stats.spanMinutes
        if (gap != null && span != null) {
            chips += PreflightChip(
                "间隔",
                String.format(Locale.US, "典型 %.0f 秒 · 跨度 %.1f 分钟", gap, span)
            )
        } else if (stats.count >= 2) {
            chips += PreflightChip("间隔", "拍摄时间不足")
        }
        if (stats.badGapCount > 0) {
            chips += PreflightChip("间隔偏长", "${stats.badGapCount} 处（可能漏拍）", warning = true)
        }
        if (stats.missingTimeCount > 0) {
            chips += PreflightChip("无拍摄时间", "${stats.missingTimeCount} 张", warning = true)
        }
        }
        if (!panorama && !timelapse && stats.needBytes > 0L) {
            val tight = stats.freeBytes < stats.needBytes + stats.needBytes / 5
            chips += PreflightChip(
                "缓存",
                "预计占用 ${formatBytes(stats.needBytes)} · 可用 ${formatBytes(stats.freeBytes)}",
                warning = tight
            )
        }
        if (!panorama && !timelapse && stats.count >= 2 && stats.estMinutes > 0.0) {
            chips += PreflightChip(
                "预计耗时",
                String.format(Locale.US, "约 %.0f 分钟（粗估）", maxOf(1.0, stats.estMinutes))
            )
        }
        return chips
    }
}

/**
 * v70 第④期全景规则 (纯函数): 张数门槛与单张长边封顶与既有下发语义
 * 逐项一致 (PanoViewModel 原口径: 2～12 张; >6 张单张长边 2048,
 * 否则 4096), 本期只把校验提前到选图/参数页明示, 不改引擎下发。
 */
object PanoRules {
    const val MIN_FRAMES = 2
    const val MAX_FRAMES = 12

    fun canStart(count: Int): Boolean = count in MIN_FRAMES..MAX_FRAMES

    /** 不能开始的原因; 可开始时 null。界面据此禁用并明示, 不静默。 */
    fun startBlockReason(count: Int): String? = when {
        count < MIN_FRAMES -> "全景至少需要 2 张照片（当前 $count 张）"
        count > MAX_FRAMES -> "全景最多 12 张照片（当前 $count 张），请删掉多余的再开始"
        else -> null
    }

    /** 选图追加后超上限提醒; 未超返回 null (与延时提醒同口径)。 */
    fun overLimitNotice(count: Int): String? =
        if (count > MAX_FRAMES)
            "注意：全景上限 $MAX_FRAMES 张，当前 $count 张，超出将明确报错，请删减。"
        else null

    /** 单张长边封顶 (与 PanoViewModel 下发 maxDim 同口径)。 */
    fun maxDimFor(count: Int): Int = if (count > 6) 2048 else 4096
}

/**
 * 六模式入口启动判定 (纯函数, 批11): 深空/地景/彗星/全景/延时/星轨
 * (含纯天空/流星同口径) 空选/单帧/超限在启动前统一拦截, 不再靠
 * 各入口散落的 `<2` 判断——彗星此前选 2 张界面放行、引擎才报
 * insufficient_frames; 星轨单帧引擎曾假成功 valid=1 与界面门不一致。
 * 判定带 requested/effective/reason 三元组供 diag/CrashLog 对账:
 * 放行 effective=入口 id、reason 空; 拦截 effective 空、reason 枚举。
 * 全景/延时文案沿用 PanoRules/TimelapseRules 原文案不改口径。
 */
object ModeStartRules {
    data class Decision(
        val requested: String,
        val effective: String,
        val reason: String,
        val message: String?
    ) {
        val canStart: Boolean get() = message == null
        fun diagLine(count: Int): String =
            "mode_start_requested=$requested mode_start_effective=$effective " +
                "mode_start_reason=$reason mode_start_count=$count"
    }

    fun minFrames(entry: StackModeEntry): Int = when (entry) {
        StackModeEntry.COMET -> 3
        StackModeEntry.TIMELAPSE -> TimelapseRules.MIN_FRAMES
        else -> 2
    }

    fun maxFrames(entry: StackModeEntry): Int? = when (entry) {
        StackModeEntry.PANORAMA -> PanoRules.MAX_FRAMES
        StackModeEntry.TIMELAPSE -> TimelapseRules.MAX_FRAMES
        else -> null // 堆栈类无总张数上限 (批7判定线待拍板, 不自创)
    }

    fun decision(
        entry: StackModeEntry, count: Int,
        timelapseParams: TimelapseParams = TimelapseParams()
    ): Decision {
        fun blocked(reason: String, message: String) =
            Decision(entry.id, "", reason, message)
        return when (entry) {
            StackModeEntry.PANORAMA -> when {
                count < PanoRules.MIN_FRAMES ->
                    blocked("insufficient_frames", PanoRules.startBlockReason(count)!!)
                count > PanoRules.MAX_FRAMES ->
                    blocked("too_many_frames", PanoRules.startBlockReason(count)!!)
                else -> Decision(entry.id, entry.id, "", null)
            }
            StackModeEntry.TIMELAPSE -> {
                val block = TimelapseRules.startBlockReason(count, timelapseParams)
                when {
                    block == null -> Decision(entry.id, entry.id, "", null)
                    count < TimelapseRules.MIN_FRAMES ->
                        blocked("insufficient_frames", block)
                    count > TimelapseRules.MAX_FRAMES ->
                        blocked("too_many_frames", block)
                    else -> blocked("stride_output_too_few", block)
                }
            }
            else -> {
                val min = minFrames(entry)
                if (count < min) blocked(
                    "insufficient_frames",
                    "${entry.title}至少需要 $min 张照片（当前 $count 张）"
                ) else Decision(entry.id, entry.id, "", null)
            }
        }
    }
}

/** 全景进度阶段 (与③期阶段清单同呈现口径, 只按现有进度文案映射)。 */
enum class PanoStage(val title: String, val subtitle: String) {
    READ("读取照片", "解码 · RAW 引擎渲染"),
    DETECT("检测星点", "每张找星作对齐锚点"),
    MATCH("匹配重叠", "相邻照片星点配准"),
    BLEND("拼接融合", "投影变形 · 羽化融合 · 裁黑边")
}

object PanoStages {
    /**
     * 进度文案 -> 阶段下标; -1 映射不到不推进。
     * 文案来源: PanoViewModel「正在读取第 x/y 张」与引擎 job=pano
     * 「正在渲染第 x 张 RAW…」/ pano.rs「正在检测星点…/正在匹配重叠
     * 区域…/正在拼接融合…」, 不新增引擎通道。
     */
    fun stageIndexOf(progressText: String): Int {
        val text = progressText.trim()
        return when {
            text.startsWith("正在读取") || text.startsWith("正在渲染") ->
                PanoStage.READ.ordinal
            text.startsWith("正在检测星点") -> PanoStage.DETECT.ordinal
            text.startsWith("正在匹配") -> PanoStage.MATCH.ordinal
            text.startsWith("正在拼接") -> PanoStage.BLEND.ordinal
            else -> -1
        }
    }
}
