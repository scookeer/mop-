package com.muse.starfieldstacker

import ai.onnxruntime.OnnxJavaType
import ai.onnxruntime.OnnxTensor
import ai.onnxruntime.OrtEnvironment
import ai.onnxruntime.OrtException
import ai.onnxruntime.OrtSession
import java.io.Closeable
import java.io.File
import java.nio.FloatBuffer
import java.nio.ShortBuffer

/**
 * 标准 ORT 运行时接线 (副本, 未合并; 实验默认关):
 * - 依赖 com.microsoft.onnxruntime:onnxruntime-android
 *   1.32.0 标准 AAR 已落盘实测: 59,335,382B 四 ABI
 *   (arm64-v8a/armeabi-v7a/x86/x86_64), sha256
 *   8e8dbb41..ad628 与 Maven sha1/md5 一致; 旧
 *   26,609,594B 双 ABI 估算 (1.18 例) 已证伪作废。
 *   本 App 仅 arm64 (abiFilters), arm64 .so 未压缩
 *   36,429,976B, 见常量; APK 增量须构建差分定版。
 * - 降噪单开 = 链 A 缩星关: nox 分离 starless ->
 *   denoise 只施 starless -> 星层加回 (引擎重合成)。
 *   故本运行时同时承载 denoise (内置 asset 字节) 与
 *   nox (可选包文件) 两模型; 无 nox 包时 runNox 明示
 *   no_model_pack, 不静默替代。
 * - session 串行驻留: 建一模型 session 前关另一模型,
 *   峰值压单 session 量级 (主机 bench 双 session 常驻
 *   估计约 1.0-1.1GiB, 串行约 0.58GiB; 真机未验)。
 *   链 A 分阶段调用 (先 nox 全 tile 再 denoise 全
 *   tile), 不交错, 无反复重载。
 * - EP 口径: CPU EP 默认; XNNPACK 显式 opt-in
 *   (useXnnpack, 默认关, 真机锚后拍板); NNAPI 不加
 *   (选型口径 NNAPI 不默认)。线程 intra-op=1,
 *   XNNPACK 线程=物理核数 (选型口径, 真机标定)。
 * - 两开关默认关时 MainActivity 不构造本类、不查包、
 *   不读模型; 构造本身不建 session (懒建)。
 * - denoise provenance 本机判定不阻塞副本推进;
 *   正式分发口径以 NOTICE/provenance 为准, 本接线
 *   不擅自解除; 二趟编排已硬接 (首趟成品 -> provider
 *   文件 -> 第二趟引擎), 真机未验, 失败 effective=0
 *   reason 明示降级, 不假装生效。
 */
class OrtAiRuntime(
    private val denoiseModel: ByteArray,
    private val noxModelFile: File?,
    private val useXnnpack: Boolean = false
) : AiChainProvider.AiInferenceRuntime, Closeable {

    override val name: String =
        if (useXnnpack) "ort-standard+xnnpack" else "ort-standard+cpu"

    private val env: OrtEnvironment = OrtEnvironment.getEnvironment()
    private var denoiseSession: OrtSession? = null
    private var noxSession: OrtSession? = null

    /** 最近驻留的 session 种类 ("denoise"/"nox"/""), diag 用。 */
    @Volatile var resident: String = ""
        private set

    /** 实际生效 provider (cpu/xnnpack), diag 用; 回退后更新。 */
    @Volatile var lastProvider: String =
        if (useXnnpack) "xnnpack" else "cpu"
        private set
    private var xnnpackFallback = false

    private fun <T> stage(name: String, block: () -> T): T = try {
        block()
    } catch (t: AiTwoPassOrchestrator.StageException) {
        throw t
    } catch (t: Throwable) {
        throw AiTwoPassOrchestrator.StageException(name, t)
    }

    private fun sessionOptions(
        xnnpack: Boolean = useXnnpack || xnnpackFallback
    ): OrtSession.SessionOptions {
        val opts = OrtSession.SessionOptions()
        opts.setIntraOpNumThreads(1)
        opts.setInterOpNumThreads(1)
        if (xnnpack) {
            opts.addXnnpack(
                mapOf("intra_op_num_threads" to
                    Runtime.getRuntime().availableProcessors().toString()))
        }
        return opts
    }

    @Synchronized
    private fun denoise(): OrtSession {
        denoiseSession?.let { return it }
        noxSession?.close(); noxSession = null
        val s = stage("denoise_session_create") {
            sessionOptions().use { env.createSession(denoiseModel, it) } }
        denoiseSession = s
        resident = "denoise"
        return s
    }

    @Synchronized
    private fun nox(): OrtSession {
        noxSession?.let { return it }
        val f = noxModelFile
            ?: throw IllegalStateException("no_model_pack")
        if (!f.isFile) throw IllegalStateException("no_model_pack")
        denoiseSession?.close(); denoiseSession = null
        val s = stage("nox_session_create") {
            sessionOptions().use { env.createSession(f.absolutePath, it) } }
        noxSession = s
        resident = "nox"
        return s
    }

    override fun runDenoise(inputFp16: ShortArray): ShortArray =
        withXnnpackFallback { runDenoiseOnce(inputFp16) }

    private fun runDenoiseOnce(inputFp16: ShortArray): ShortArray {
        val plane = AiChainProvider.TILE * AiChainProvider.TILE
        require(inputFp16.size == 4 * plane) { "denoise_input_size" }
        val session = denoise()
        val inputName = session.inputNames.first()
        return stage("denoise_run") { OnnxTensor.createTensor(
            env, ShortBuffer.wrap(inputFp16),
            longArrayOf(1, 4, AiChainProvider.TILE.toLong(),
                AiChainProvider.TILE.toLong()),
            OnnxJavaType.FLOAT16
        ).use { input ->
            session.run(mapOf(inputName to input)).use { result ->
                val out = result.get(0) as OnnxTensor
                // 真 jar 1.32.0 无 float16Buffer: fp16 输出经
                // shortBuffer 读原始位 (javap 核签名)。
                val buf = out.shortBuffer
                require(buf.remaining() == 3 * plane) {
                    "denoise_output_size" }
                val dst = ShortArray(3 * plane)
                buf.get(dst)
                dst
            }
        } }
    }

    override fun runNox(input: FloatArray): FloatArray =
        withXnnpackFallback { runNoxOnce(input) }

    /**
     * CPU EP 对 fp16 内部图 (nox/denoise 权重与中间张量 fp16,
     * IO fp32/fp16) 在 ARM 上可能缺 kernel: OrtException 时
     * 关 session 切 XNNPACK (AAR 内含, Conv/ConvTranspose 明示
     * FLOAT16) 重试一次; OOM/链接错误不重试以免加重。
     * 真机未验, provider 入 diag, 数值差以真机对照为准。
     */
    @Synchronized
    private fun <T> withXnnpackFallback(block: () -> T): T {
        return try {
            block()
        } catch (t: AiTwoPassOrchestrator.StageException) {
            val cause = t.cause
            if (useXnnpack || xnnpackFallback ||
                cause !is OrtException) throw t
            denoiseSession?.close(); denoiseSession = null
            noxSession?.close(); noxSession = null
            resident = ""
            xnnpackFallback = true
            lastProvider = "xnnpack_fallback"
            block()
        }
    }

    private fun runNoxOnce(input: FloatArray): FloatArray {
        val plane = AiChainProvider.TILE * AiChainProvider.TILE
        require(input.size == 3 * plane) { "nox_input_size" }
        val session = nox()
        val inputName = session.inputNames.first()
        return stage("nox_run") { OnnxTensor.createTensor(
            env, FloatBuffer.wrap(input),
            longArrayOf(1, 3, AiChainProvider.TILE.toLong(),
                AiChainProvider.TILE.toLong())
        ).use { tensor ->
            session.run(mapOf(inputName to tensor)).use { result ->
                val out = result.get(0) as OnnxTensor
                val buf = out.floatBuffer
                    ?: throw IllegalStateException("nox_output_type")
                require(buf.remaining() == 3 * plane) { "nox_output_size" }
                val dst = FloatArray(3 * plane)
                buf.get(dst)
                dst
            }
        } }
    }

    @Synchronized
    override fun close() {
        denoiseSession?.close(); denoiseSession = null
        noxSession?.close(); noxSession = null
        resident = ""
    }

    companion object {
        /** 标准 AAR 依赖版本 pin (与主机 bench ORT 同版)。 */
        const val ORT_VERSION = "1.32.0"
        /** AAR 落盘实测字节 (Maven Central, 四 ABI)。 */
        const val AAR_BYTES = 59_335_382L
        const val AAR_SHA256 =
            "8e8dbb412ed4939675a157702f0c1e3621b436a645af7f7244536ac20bfad628"
        /** arm64-v8a 两 .so 未压缩字节合计 (36,307,784+122,192)。 */
        const val ARM64_SO_BYTES = 36_429_976L
        /** arm64 .so 在 AAR 内压缩字节合计 (13,739,663+35,850)。 */
        const val ARM64_SO_COMPRESSED = 13_775_513L
        /** APK 增量实测口径 (2026-12-31 AAR 落盘):
         *  classes.jar 压缩 139,922 (dex 化后以构建差分
         *  定版); asset deflate 2,019,162 + NOTICE/
         *  provenance deflate 930; arm64 双 .so ELF LOAD
         *  p_align=0x4000 (16KB 对齐兼容)。
         *  压缩 .so 口径 (legacy packaging) 合计
         *  15,935,527; 现行 useLegacyPackaging=false
         *  .so stored 未压 + 每 .so <16KB 对齐填充,
         *  合计 38,589,990 + 填充/zip 头。 */
        const val APK_INCREMENT_COMPRESSED_SO =
            ARM64_SO_COMPRESSED + 139_922L + 2_020_092L
        const val APK_INCREMENT_STORED_SO =
            ARM64_SO_BYTES + 139_922L + 2_020_092L
        const val APK_INCREMENT_EST = APK_INCREMENT_STORED_SO

        /** ORT native 库可加载性探针; 只在 AI 开关开时调用。 */
        fun isAvailable(): Boolean = try {
            OrtEnvironment.getEnvironment()
            true
        } catch (t: Throwable) {
            false
        }
    }
}
