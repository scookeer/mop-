package com.muse.starfieldstacker

/**
 * 输入格式提示。v67.4.25 起相机原生 RAW 经 LibRaw 直读进线性管线
 * (Bayer CFA); X-Trans / Foveon / 4 通道格式 (像素偏移移、mRAW/sRAW、
 * 索尼无损中/小档) 由引擎探测明确拒绝并给出原因。纯函数, 便于单元测试。
 */
object RawFormatHint {
    private val cameraRawExtensions = setOf(
        "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf",
        "rw2", "pef", "srw", "3fr", "erf", "kdc", "mrw", "x3f", "arq", "iiq"
    )

    fun extensionOf(name: String?): String {
        if (name == null) return ""
        val dot = name.lastIndexOf('.')
        return if (dot < 0 || dot == name.length - 1) "" else name.substring(dot + 1).lowercase()
    }

    fun isCameraRaw(name: String?): Boolean = extensionOf(name) in cameraRawExtensions

    fun isCameraRawNotDng(name: String?): Boolean = isCameraRaw(name)

    /** 是否走引擎渲染 (全景/蒙版底图): DNG 与相机 RAW 都不能靠系统解码器。 */
    fun needsEngineRender(name: String?): Boolean =
        isCameraRaw(name) || extensionOf(name) == "dng"

    fun message(names: List<String>): String {
        val exts = names.map { extensionOf(it).uppercase() }.distinct().joinToString("/")
        return "选入了 ${names.size} 张 $exts 相机原生 RAW：将直读进线性管线堆栈（无需转 DNG）。" +
            "注意整组须为同一类 RAW；富士 X-Trans、像素偏移移、mRAW/sRAW、索尼无损中/小档暂不支持，" +
            "处理时会明确报错。"
    }
}
