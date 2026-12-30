package com.muse.starfieldstacker

/**
 * 用户可见摄影工作流与底层引擎模式的映射。
 * workflowId 持久化到任务快照；engineMode 只传给现有 Rust 引擎。
 * 两者刻意分离，避免未来新增工作流时破坏既有 JNI/Rust 数值协议。
 */
internal enum class PhotographyMode(
    val workflowId: Int,
    val title: String,
    val description: String,
    val engineMode: Int?,
    val available: Boolean,
    val requiresMeteorFusion: Boolean = false,
    val category: Category
) {
    LANDSCAPE(0, "地景堆栈", "天空星点对齐，地面保持冻结", NativeEngine.MODE_LANDSCAPE, true, category = Category.STACK),
    SKY(1, "纯天空堆栈", "全图星点对齐，适合银河与深空", NativeEngine.MODE_SKY, true, category = Category.STACK),
    TRAILS(2, "星轨堆栈", "不做星点对齐，逐帧轨迹融合", NativeEngine.MODE_TRAILS, true, category = Category.TRAILS),
    METEOR(3, "流星摄影", "独立工作流：天空对齐并强制启用流星保留融合", NativeEngine.MODE_METEOR, true, requiresMeteorFusion = true, category = Category.METEOR),
    PANORAMA(4, "全景拼接", "选 2～12 张同相机同焦距照片，按星星对齐拼成大图", null, true, category = Category.PANORAMA),
    // 窄带入口已移除 (用户拍板): SHO/HOO 引擎 (nbcomet.rs / job=sho /
    // NativeEngine sho 能力) 保留不删, 但界面不给入口。枚举条目保留占位:
    // workflowId=5 不复用、彗星 workflowId=6 不重编号; available=false 使
    // selectable 不含窄带 (主界面六模式), 且 fromWorkflowId(5) 走既有
    // 不可用回退到 LANDSCAPE, 旧快照不显示窄带、不按窄带跑、不崩。
    NARROWBAND(5, "窄带合成", "SII/Ha/OIII 分组堆栈后通道映射合成 (SHO/HOO)", null, false, category = Category.STACK),
    COMET(6, "彗星双栈", "星空对齐+彗星对齐双栈，蒙版内替换合成（蒙版半径自动，不可调）", NativeEngine.MODE_SKY, true, category = Category.STACK),
    // 进阶延时摄影: workflowId=7 (预留位落地, 旧 ID 不重编号)。
    // 不走引擎堆栈 job (engineMode=null, 与全景同类): 逐帧解码走
    // FrameIo 链, 星点对齐为 Kotlin 等价实现 (引擎不暴露逐帧变换),
    // 地景蒙版复用引擎 maskModel/maskRender, MediaCodec 硬编 MP4。
    // 旧快照无 7 不受影响; 旧版读到 7 会按未知 ID 回退地景 (不崩)。
    TIMELAPSE(7, "延时摄影", "星点对齐稳像、地面冻结、去闪烁，合成延时视频", null, true, category = Category.TIMELAPSE);

    enum class Category { STACK, TRAILS, METEOR, PANORAMA, TIMELAPSE }

    /** 地景蒙版口径: 地景堆栈与延时地面冻结共用引擎蒙版链。 */
    val usesHorizonMask: Boolean get() = this == LANDSCAPE || this == TIMELAPSE
    val supportsMeteorFusion: Boolean get() = this == LANDSCAPE || this == SKY || this == METEOR
    val supportsTrailFade: Boolean get() = this == TRAILS
    val supportsGroundDenoise: Boolean get() = this == LANDSCAPE
    /** 深空档 (主暗场相减/深空调性) 只在纯天空 (深空) 模式内提供。 */
    val supportsDeepsky: Boolean get() = this == SKY
    val supportsRawFrameQuality: Boolean get() = this != TRAILS && this != PANORAMA && this != NARROWBAND && this != TIMELAPSE && available

    companion object {
        val selectable: List<PhotographyMode> = entries.filter { it.available }
        val all: List<PhotographyMode> = entries.toList()

        fun fromWorkflowId(id: Int): PhotographyMode =
            entries.firstOrNull { it.workflowId == id }?.takeIf { it.available } ?: LANDSCAPE

        fun fromPersisted(workflowId: Int?, engineMode: Int): PhotographyMode {
            if (workflowId != null) return fromWorkflowId(workflowId)
            // 兼容 v48 及更早任务快照：旧快照没有 workflowMode。
            return when (engineMode) {
                NativeEngine.MODE_SKY -> SKY
                NativeEngine.MODE_TRAILS -> TRAILS
                NativeEngine.MODE_METEOR -> METEOR
                else -> LANDSCAPE
            }
        }
    }
}
