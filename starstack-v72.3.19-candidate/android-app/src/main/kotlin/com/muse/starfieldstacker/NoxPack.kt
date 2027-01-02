package com.muse.starfieldstacker

import java.io.File
import java.security.MessageDigest

/**
 * 缩星 noX 可选包 (副本集成, 未合并): 模型不进基础 APK,
 * 用户显式导入后校验落盘 filesDir/nox_pack/。fp16 版
 * 108,852,679B (fp32 217,689,625B 减半), 双组 0..1 锚
 * 差 0.0pp (report-fp16.md)。输入口径冻结显示域 RGB
 * 0..1 原值, 无归一化无 sigma; 口径/版本不符拒绝启用。
 * 运行时 (ORT/ncnn) 待魅族实测拍板: 包就绪但无运行时时
 * reason=inference_failed 明示, 不假装生效。
 * 模型 MIT (c)2023 Christopher Harvey, 包内须附 LICENSE。
 */
object NoxPack {
    const val PACK_ID = "nox_color_fp16"
    const val PACK_VERSION = 1
    const val MODEL_FILE = "nox_color_fp16.onnx"
    const val MODEL_BYTES = 108_852_679L
    const val MODEL_SHA256 =
        "cba325505551a93cbc17cfd570cbe604ea5eeab3239d90721eda82021fd36946"
    const val INPUT_DOMAIN = "display_rgb_0_1"
    const val TILE = 512
    const val STEP = 256
    const val BORDER = 128
    const val ANCHOR_REF = "report-anchor01+report-fp16"
    /** 导入落盘随附 LICENSE 原文 (MIT, 双署名)。 */
    const val LICENSE_TEXT = """My code is made available under the MIT License, detailed below. Sections of
code in nox.py, as indicated by comments, are Copyright (c) 2018-2019 Nikita
Misiura and are used under the same MIT License.

MIT License

Copyright (c) 2023 charvey2718

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""

    enum class State { NO_PACK, UNREADABLE, INCOMPATIBLE, READY }

    data class Manifest(
        val packId: String, val packVersion: Int, val modelFile: String,
        val modelBytes: Long, val modelSha256: String,
        val inputDomain: String, val tile: Int, val step: Int,
        val border: Int, val minAppVersion: String,
        val license: String, val anchorRef: String
    )

    data class Status(
        val state: State, val manifest: Manifest? = null,
        val detail: String = ""
    ) {
        /** 引擎 diag reason (READY 且运行时未落地时 inference_failed)。 */
        val engineReason: String get() = when (state) {
            State.NO_PACK -> "no_model_pack"
            State.UNREADABLE -> "model_pack_unreadable"
            State.INCOMPATIBLE -> "model_pack_incompatible"
            State.READY -> "inference_failed"
        }
    }

    fun packDir(filesDir: File) = File(filesDir, "nox_pack")

    /** UI 状态文案: 无包明示未装+导入方式, 不静默。 */
    fun statusLabel(st: Status): String = when (st.state) {
        State.NO_PACK -> "noX 可选包：未装（约 109MB，不随基础包分发；点导入选择 nox_color_fp16.onnx，校验 sha256 后落盘）"
        State.READY -> "noX 可选包：已就绪（fp16，sha256 已校验）"
        State.UNREADABLE -> "noX 可选包：不可读（${st.detail}），请重新导入"
        State.INCOMPATIBLE -> "noX 可选包：口径不符（${st.detail}），请导入 fp16 版"
    }

    fun manifestJson(): String = """{
  "pack_id": "$PACK_ID",
  "pack_version": $PACK_VERSION,
  "model_file": "$MODEL_FILE",
  "model_bytes": $MODEL_BYTES,
  "model_sha256": "$MODEL_SHA256",
  "input_domain": "$INPUT_DOMAIN",
  "tile": $TILE,
  "step": $STEP,
  "border": $BORDER,
  "min_app_version": "72.3.1",
  "license": "MIT",
  "anchor_ref": "$ANCHOR_REF"
}
"""

    /** 手写字段提取 (无 org.json 依赖, 纯逻辑可测); 缺字段返 null。 */
    fun parseManifest(text: String): Manifest? {
        fun str(k: String): String? =
            Regex("\"" + k + "\"\\s*:\\s*\"([^\"]*)\"").find(text)?.groupValues?.get(1)
        fun num(k: String): Long? =
            Regex("\"" + k + "\"\\s*:\\s*([0-9]+)").find(text)?.groupValues?.get(1)?.toLongOrNull()
        val packId = str("pack_id") ?: return null
        val packVersion = num("pack_version")?.toInt() ?: return null
        val modelFile = str("model_file") ?: return null
        val modelBytes = num("model_bytes") ?: return null
        val modelSha = str("model_sha256") ?: return null
        val domain = str("input_domain") ?: return null
        val tile = num("tile")?.toInt() ?: return null
        val step = num("step")?.toInt() ?: return null
        val border = num("border")?.toInt() ?: return null
        val minApp = str("min_app_version") ?: return null
        val license = str("license") ?: return null
        val anchor = str("anchor_ref") ?: return null
        return Manifest(packId, packVersion, modelFile, modelBytes,
            modelSha, domain, tile, step, border, minApp, license, anchor)
    }

    /** 口径/版本兼容门: 任一不符 INCOMPATIBLE, 不降级猜测。 */
    fun validateManifest(m: Manifest): State = when {
        m.packId != PACK_ID || m.packVersion != PACK_VERSION -> State.INCOMPATIBLE
        m.modelFile != MODEL_FILE || m.modelBytes != MODEL_BYTES -> State.INCOMPATIBLE
        m.modelSha256 != MODEL_SHA256 -> State.INCOMPATIBLE
        m.inputDomain != INPUT_DOMAIN -> State.INCOMPATIBLE
        m.tile != TILE || m.step != STEP || m.border != BORDER -> State.INCOMPATIBLE
        m.license != "MIT" -> State.INCOMPATIBLE
        else -> State.READY
    }

    fun sha256Hex(f: File): String {
        val md = MessageDigest.getInstance("SHA-256")
        f.inputStream().use { input ->
            val buf = ByteArray(64 * 1024)
            while (true) {
                val n = input.read(buf)
                if (n < 0) break
                md.update(buf, 0, n)
            }
        }
        return md.digest().joinToString("") { "%02x".format(it) }
    }

    /**
     * 包状态: 未装 NO_PACK; manifest 缺失/不可解析/模型缺失
     * 或字节不符 UNREADABLE; 口径不符 INCOMPATIBLE。
     * verifyHash=true 时全量 sha256 (导入后/手动校验用,
     * 每趟堆栈不重复全量哈希 109MB)。
     */
    fun status(filesDir: File, verifyHash: Boolean = false): Status {
        val dir = packDir(filesDir)
        if (!dir.isDirectory) return Status(State.NO_PACK)
        val mf = File(dir, "manifest.json")
        val model = File(dir, MODEL_FILE)
        if (!mf.isFile && !model.isFile) return Status(State.NO_PACK)
        if (!mf.isFile) return Status(State.UNREADABLE, detail = "manifest_missing")
        val manifest = try {
            parseManifest(mf.readText())
        } catch (e: Exception) { null }
            ?: return Status(State.UNREADABLE, detail = "manifest_unparseable")
        val compat = validateManifest(manifest)
        if (compat != State.READY) return Status(compat, manifest, "manifest_mismatch")
        if (!model.isFile) return Status(State.UNREADABLE, manifest, "model_missing")
        if (model.length() != MODEL_BYTES)
            return Status(State.UNREADABLE, manifest, "model_bytes=${model.length()}")
        if (verifyHash && sha256Hex(model) != MODEL_SHA256)
            return Status(State.UNREADABLE, manifest, "model_sha256_mismatch")
        return Status(State.READY, manifest)
    }

    /**
     * 显式导入安装: 先全量 sha256 校验源模型, 通过才原子
     * 落盘 (tmp+rename), 旧包保留至新包校验通过后替换。
     * 不静默下载; 获取方式 (下载/导入) 待拍板, 本入口只接
     * 已取得的本地文件。失败不留半成品。
     */
    fun install(filesDir: File, modelSrc: File, licenseText: String): Status {
        if (!modelSrc.isFile || modelSrc.length() != MODEL_BYTES ||
            sha256Hex(modelSrc) != MODEL_SHA256
        ) return Status(State.UNREADABLE, detail = "import_verify_failed")
        val dir = packDir(filesDir).apply { mkdirs() }
        val tmp = File(dir, "$MODEL_FILE.tmp")
        return try {
            modelSrc.inputStream().use { input ->
                tmp.outputStream().use { input.copyTo(it) }
            }
            if (tmp.length() != MODEL_BYTES || sha256Hex(tmp) != MODEL_SHA256) {
                tmp.delete()
                return Status(State.UNREADABLE, detail = "copy_verify_failed")
            }
            val dst = File(dir, MODEL_FILE)
            if (dst.exists()) dst.delete()
            if (!tmp.renameTo(dst)) {
                tmp.delete()
                return Status(State.UNREADABLE, detail = "rename_failed")
            }
            File(dir, "manifest.json").writeText(manifestJson())
            File(dir, "LICENSE").writeText(licenseText)
            status(filesDir, verifyHash = true)
        } catch (e: Exception) {
            tmp.delete()
            Status(State.UNREADABLE, detail = "install_exception")
        }
    }

    /** 用户手动删除 (开关偏好保留, effective 回 0 明示)。 */
    fun deletePack(filesDir: File): Long {
        val dir = packDir(filesDir)
        var freed = 0L
        if (dir.exists()) dir.walkBottomUp().forEach {
            val len = if (it.isFile) it.length() else 0L
            if (it.delete()) freed += len
        }
        return freed
    }

    fun packBytes(filesDir: File): Long {
        val dir = packDir(filesDir)
        if (!dir.exists()) return 0L
        return dir.walkTopDown().filter { it.isFile }.sumOf { it.length() }
    }
}
