package com.muse.starfieldstacker

import android.content.Context
import android.content.res.AssetManager
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.nio.charset.StandardCharsets
import java.nio.file.Files
import java.util.ArrayList
import java.util.Locale
import java.util.regex.Pattern

/**
 * 应用内自检的“存储 + 判定 + 摘要渲染 + 分享打包”(原名 SelfCheckLegacy; v3.1.6 线三, V6.2 由 Java 逐行翻译)。度量在 Rust selfcheck.rs。规格 SELFCHECK_SPEC.md §3/§4。
 *
 * 引擎 (Rust selfcheck.rs) 在组装末端对最终平面只读度量, 产出
 * JSON 随 stack 结果带回 (selfcheck_b64)。本类负责: 存储
 * (filesDir/selfcheck/last.json + history/ 最近 20 趟)、与上趟的
 * 可比性判定、按 §3.3 规则判定 (绝对门优先, run10 色斑门出厂
 * 内置于 assets/selfcheck_ref.json, 禁止为变绿放宽)、渲染摘要
 * 自检段 (引擎摘要一字不改, 本段由 Java 拼接), 以及打包分享
 * 的 zip 组装 (STORED 条目)。
 *
 * 本类任何失败都吞掉并记 CrashLog, 只回一行说明, 绝不影响主流程。
 *
 * 翻译约束: 与原 Java 逐分支/逐格式串等价; 阈值、门限、%%、
 * 格式化口径一律不改。回归 fixtures 仍需构建机按原计划补齐。
 */
object SelfCheckJudge {

    // ---------- 存储 ----------

    internal fun dir(ctx: Context): File {
        val d = File(ctx.filesDir, "selfcheck")
        d.mkdirs()
        return d
    }

    internal fun lastFile(ctx: Context): File = File(dir(ctx), "last.json")

    internal fun historyDir(ctx: Context): File {
        val d = File(dir(ctx), "history")
        d.mkdirs()
        return d
    }

    /**
     * 出厂基线: 首启从 assets 复制到 filesDir。v3.1.7 起按
     * ref_version 刷新: assets 的版本更高时覆盖已存文件 (否则
     * 覆盖安装后旧 ref.json 会一直生效, trusted 标记/基线换算
     * 等出厂更新永远落不了地)。
     */
    internal fun loadRef(ctx: Context): JSONObject? {
        try {
            val f = File(dir(ctx), "ref.json")
            val am: AssetManager = ctx.assets
            val assetBytes: ByteArray = am.open("selfcheck_ref.json").use { input ->
                val bos = ByteArrayOutputStream()
                val buf = ByteArray(8192)
                while (true) {
                    val n = input.read(buf)
                    if (n <= 0) break
                    bos.write(buf, 0, n)
                }
                bos.toByteArray()
            }
            val assetRef = JSONObject(String(assetBytes, StandardCharsets.UTF_8))
            val stored: JSONObject? = if (f.exists()) readJson(f) else null
            val assetVer = assetRef.optInt("ref_version", 0)
            val storedVer = stored?.optInt("ref_version", 0) ?: -1
            if (stored == null || storedVer < assetVer) {
                FileOutputStream(f).use { os -> os.write(assetBytes) }
                return assetRef
            }
            return stored
        } catch (t: Throwable) {
            // 兜底: 退回已存文件 (与 v3.1.6 行为一致)
            try {
                val f = File(dir(ctx), "ref.json")
                if (f.exists()) {
                    return JSONObject(String(Files.readAllBytes(f.toPath()),
                            StandardCharsets.UTF_8))
                }
            } catch (ignored: Throwable) {
            }
            return null
        }
    }

    private fun readJson(f: File?): JSONObject? {
        try {
            if (f == null || !f.exists()) return null
            return JSONObject(String(Files.readAllBytes(f.toPath()),
                    StandardCharsets.UTF_8))
        } catch (t: Throwable) {
            return null
        }
    }

    private fun writeJson(f: File, o: JSONObject) {
        try {
            Files.write(f.toPath(), o.toString().toByteArray(StandardCharsets.UTF_8))
        } catch (ignored: Throwable) {
        }
    }

    private fun trimHistory(ctx: Context) {
        try {
            val fs = historyDir(ctx).listFiles { _, name -> name.endsWith(".json") }
            if (fs == null || fs.size <= 20) return
            fs.sortWith { a, b -> a.name.compareTo(b.name) }
            for (i in 0 until fs.size - 20) {
                fs[i].delete()
            }
        } catch (ignored: Throwable) {
        }
    }

    // ---------- 可比性 (§3.2) ----------

    private class Comp {
        var hasPrev = false
        var allIncomp = false   // mode/input_kind/diag/w/h 不同 → 全不可比
        var bgIncomp = false    // mw/enhance/purity/chroma 不同 → 背景类+M5/M6 不可比
        var noiseWeak = false   // 帧数差 ≤10% → 噪声类弱可比 (阈值 ×1.5)
        var noiseIncomp = false // 帧数差 >10% → 噪声类不可比
        var prevRunId = ""
        var note = ""

        fun noiseOk() = hasPrev && !allIncomp && !bgIncomp && !noiseIncomp
        fun bgOk() = hasPrev && !allIncomp && !bgIncomp
        fun plainOk() = hasPrev && !allIncomp

        /** 弱可比时相对门超出幅度 ×1.5。 */
        fun weakMul(noiseClass: Boolean) = if (noiseClass && noiseWeak) 1.5 else 1.0
    }

    private fun compare(cur: JSONObject, prev: JSONObject?): Comp {
        val c = Comp()
        if (prev == null) return c
        c.hasPrev = true
        c.prevRunId = prev.optString("run_id", "")
        try {
            val a = cur.getJSONObject("mode_key")
            val b = prev.getJSONObject("mode_key")
            if (a.optString("mode") != b.optString("mode")
                    || a.optString("input_kind") != b.optString("input_kind")
                    || a.optString("diag_mode") != b.optString("diag_mode")
                    || a.optInt("w") != b.optInt("w")
                    || a.optInt("h") != b.optInt("h")) {
                c.allIncomp = true
                c.note = "注：本趟与上趟模式/尺寸不同，全部指标只报数"
                return c
            }
            if (a.optInt("mw_level") != b.optInt("mw_level")
                    || a.optInt("enhance_mode") != b.optInt("enhance_mode")
                    || a.optBoolean("purity") != b.optBoolean("purity")
                    || a.optBoolean("chroma_stack") != b.optBoolean("chroma_stack")) {
                c.bgIncomp = true
                c.note = "注：本趟与上趟增强设置不同，背景类指标只报数"
            }
            val fa = a.optInt("valid_frames")
            val fb = b.optInt("valid_frames")
            if (fa > 0 && fb > 0 && fa != fb) {
                val rel = Math.abs(fa - fb) / Math.max(fa, fb).toDouble()
                if (rel <= 0.10) {
                    c.noiseWeak = true
                    if (c.note.isEmpty()) {
                        c.note = String.format(Locale.US,
                                "注：本趟帧数 %d 与上趟 %d 不同，噪声类宽松对照（阈值 ×1.5）",
                                fa, fb)
                    }
                } else {
                    c.noiseIncomp = true
                    if (c.note.isEmpty()) {
                        c.note = String.format(Locale.US,
                                "注：本趟帧数 %d 与上趟 %d 差 >10%%，噪声类指标只报数",
                                fa, fb)
                    }
                }
            }
        } catch (ignored: Throwable) {
        }
        return c
    }

    // ---------- 判定与渲染 (§3.3/§3.4) ----------

    private class V {
        var bad = 0
        var warn = 0
        val badNames: MutableList<String> = ArrayList()
        val warnNames: MutableList<String> = ArrayList()
        val lines = StringBuilder()

        fun bad(name: String) {
            bad += 1
            badNames.add(name)
        }

        fun warn(name: String) {
            warn += 1
            warnNames.add(name)
        }

        /** trusted=false 时 ❌ 降级为 ⚠ 并标注仅供参考。 */
        fun mark(verdict0: Int, trusted: Boolean): String {
            var verdict = verdict0
            if (verdict == 2 && !trusted) verdict = 1
            return if (verdict == 2) "❌" else if (verdict == 1) "⚠" else "✅"
        }

        fun downgrade(verdict: Int, trusted: Boolean) =
                if (verdict == 2 && !trusted) 1 else verdict
    }

    private fun fmtPct(v: Double): String = String.format(Locale.US, "%.2f%%", v)

    private fun fmtSci(v: Double): String {
        val s = String.format(Locale.US, "%.2e", v)
        return s.replace("e-0", "e-").replace("e+0", "e+")
    }

    private fun parseTotalSeconds(summary: String?, cur: JSONObject): Double {
        if (summary != null) {
            val m = Pattern.compile("总计\\s*([0-9]+(?:\\.[0-9]+)?)s").matcher(summary)
            if (m.find()) {
                try {
                    return m.group(1).toDouble()
                } catch (ignored: Throwable) {
                }
            }
        }
        return try {
            val pt = cur.getJSONObject("counters").getJSONObject("phase_timing")
            pt.optDouble("decode") + pt.optDouble("detect") + pt.optDouble("align") +
                    pt.optDouble("accum") + pt.optDouble("post")
        } catch (t: Throwable) {
            Double.NaN
        }
    }

    /**
     * 处理一趟引擎自检 JSON, 返回要追加在引擎摘要之后的自检段
     * (以 "\n" 开头)。status 非 ok 时只回一行说明且不入历史。
     */
    internal fun process(ctx: Context, engineJson: String?, summary: String?, runId: String?): String {
        try {
            if (engineJson.isNullOrEmpty()) {
                return "\n应用自检：无数据（引擎未产出）"
            }
            val cur = JSONObject(engineJson)
            val status = cur.optString("status", "ok")
            if (!cur.has("regions")) {
                if (status == "disabled") return "\n应用自检：已关闭"
                if (status == "unsupported_mode") return "\n应用自检：本模式不支持"
                return "\n应用自检：失败"
            }
            cur.put("run_id", runId)
            val ref = loadRef(ctx)
            val prev = readJson(lastFile(ctx))
            val comp = compare(cur, prev)
            val totalS = parseTotalSeconds(summary, cur)
            val trusted = ref?.optJSONObject("trusted")
            val trust: (String) -> Boolean = { k ->
                trusted == null || trusted.optBoolean(k, true)
            }

            val v = V()
            val regions = cur.getJSONObject("regions")
            val dnames = arrayOf("D1", "D2", "D3", "D4", "D5")

            // ---- 彩点 ----
            var dotsTotal = 0L
            val dotsReg = LongArray(5)
            for (i in 0..4) {
                val r = regions.optJSONObject(dnames[i])
                dotsReg[i] = r?.optLong("dots_total", 0) ?: 0
                dotsTotal += dotsReg[i]
            }
            run {
                var verdict = 0
                val baseNote: String
                if (dotsTotal > 30000) verdict = 2
                var baseObj: JSONObject? = null
                val usePrev = comp.noiseOk()
                if (usePrev) baseObj = prev!!.getJSONObject("regions")
                var baseTotal = 0L
                val baseReg = LongArray(5)
                if (usePrev) {
                    for (i in 0..4) {
                        val r = baseObj!!.optJSONObject(dnames[i])
                        baseReg[i] = r?.optLong("dots_total", 0) ?: 0
                        baseTotal += baseReg[i]
                    }
                    baseNote = "上趟 $baseTotal"
                } else if (ref != null && !comp.hasPrev) {
                    val rd = ref.getJSONObject("dots")
                    for (i in 0..4) baseReg[i] = rd.optLong(dnames[i], 0)
                    baseTotal = rd.optLong("total", 0)
                    baseNote = "基线 $baseTotal"
                } else {
                    baseNote = "无对照"
                }
                if (verdict == 0 && baseTotal > 0 && (usePrev || !comp.hasPrev)) {
                    val mul = comp.weakMul(true)
                    if (dotsTotal > baseTotal * (1 + 0.25 * mul)) {
                        verdict = 1
                    } else {
                        for (i in 0..4) {
                            if (baseReg[i] > 0 && dotsReg[i] > baseReg[i] * (1 + 0.4 * mul)) {
                                verdict = 1
                                break
                            }
                        }
                    }
                }
                verdict = v.downgrade(verdict, trust("dots"))
                if (verdict == 2) v.bad("彩点总计") else if (verdict == 1) v.warn("彩点总计")
                val pct = if (baseTotal > 0)
                    String.format(Locale.US, "%+.1f%%",
                            100.0 * (dotsTotal - baseTotal) / baseTotal)
                else "—"
                v.lines.append(String.format(Locale.US, "彩点： %,d（%s，%s）%s%s\n",
                        dotsTotal, baseNote, pct, v.mark(verdict, true),
                        if (verdict > 0 && !trust("dots")) "（仅供参考）" else ""))
            }

            // ---- 色斑关键格 (16 格: D1/D4 × RG/BG × s4..s32) ----
            run {
                val scales = arrayOf("s4", "s8", "s16", "s32")
                val comps = arrayOf("RG", "BG")
                val cellMsgs: MutableList<String> = ArrayList()
                var judged = 0
                var passed = 0
                var worstRatio = -1.0
                var worstName = ""
                var worstVal = 0.0
                var worstGate = 0.0
                var anyBad = false
                var anyWarn = false
                for (dn in arrayOf("D1", "D4")) {
                    val r = regions.optJSONObject(dn)
                    val mottle = r?.optJSONObject("mottle")
                    val gates: JSONObject? =
                            ref?.getJSONObject("mottle_gates_run10")?.optJSONObject(dn)
                    var basePrev: JSONObject? = null
                    var baseRef: JSONObject? = null
                    if (comp.noiseOk() && prev != null) {
                        val pr = prev.getJSONObject("regions").optJSONObject(dn)
                        basePrev = pr?.optJSONObject("mottle")
                    }
                    if (ref != null) {
                        baseRef = ref.getJSONObject("mottle_run14").optJSONObject(dn)
                    }
                    for (ci in 0..1) {
                        for (si in 0..3) {
                            if (mottle == null || gates == null) continue
                            val arr = mottle.optJSONArray(scales[si]) ?: continue
                            val curV = arr.optDouble(ci, Double.NaN)
                            val gate = gates.getJSONArray(comps[ci]).optDouble(si, Double.NaN)
                            if (curV.isNaN() || gate.isNaN()) continue
                            judged++
                            var verdict = 0
                            if (curV > gate) verdict = 2
                            var baseV = Double.NaN
                            if (basePrev != null) {
                                val ba = basePrev.optJSONArray(scales[si])
                                if (ba != null) baseV = ba.optDouble(ci, Double.NaN)
                            } else if (!comp.hasPrev && baseRef != null) {
                                baseV = baseRef.getJSONArray(comps[ci]).optDouble(si, Double.NaN)
                            }
                            if (verdict == 0 && !baseV.isNaN()) {
                                val mul = comp.weakMul(true)
                                if (curV > baseV * (1 + 0.15 * mul) && curV > baseV + 1.0 * mul) {
                                    verdict = 1
                                }
                            }
                            verdict = v.downgrade(verdict, trust("mottle"))
                            val ratio = if (gate > 0) curV / gate else 0.0
                            if (ratio > worstRatio) {
                                worstRatio = ratio
                                worstName = "$dn ${comps[ci]} ${scales[si]}"
                                worstVal = curV
                                worstGate = gate
                            }
                            if (verdict == 2) {
                                anyBad = true
                                cellMsgs.add(String.format(Locale.US,
                                        "%s %s %s %s ❌（门 %s%s）",
                                        dn, comps[ci], scales[si], fmtPct(curV), fmtPct(gate),
                                        if (baseV.isNaN()) "" else "，对照 " + fmtPct(baseV)))
                            } else if (verdict == 1) {
                                anyWarn = true
                                cellMsgs.add(String.format(Locale.US,
                                        "%s %s %s %s ⚠（门 %s，对照 %s）",
                                        dn, comps[ci], scales[si], fmtPct(curV), fmtPct(gate),
                                        fmtPct(baseV)))
                            } else {
                                passed++
                            }
                        }
                    }
                }
                if (anyBad) v.bad("色斑关键格")
                if (anyWarn) v.warn("色斑关键格")
                if (judged == 0) {
                    v.lines.append("色斑关键格： 本趟未测全（降级跳过）\n")
                } else if (cellMsgs.isEmpty()) {
                    v.lines.append(String.format(Locale.US,
                            "色斑关键格： %d 格全过 ✅（最差 %s %.2f%%，门 %.2f%%）\n",
                            judged, worstName, worstVal, worstGate))
                } else {
                    val sb = StringBuilder("色斑关键格： ")
                    val show = minOf(3, cellMsgs.size)
                    for (i in 0 until show) {
                        if (i > 0) sb.append("；")
                        sb.append(cellMsgs[i])
                    }
                    if (cellMsgs.size > show) {
                        sb.append(String.format(Locale.US, "；等 %d 格", cellMsgs.size))
                    }
                    sb.append(String.format(Locale.US, "；其余 %d 格 ✅\n", passed))
                    v.lines.append(sb)
                }
            }

            // ---- 方框代理 ----
            run {
                val sq = cur.optJSONObject("sq_step")
                val lin = if (sq != null) sq.optDouble("lin_median_x_bg", Double.NaN)
                        else Double.NaN
                val view = if (sq != null) sq.optDouble("view_median_pct_peak", Double.NaN)
                        else Double.NaN
                var viewMax = Double.NaN
                if (sq != null) {
                    val vp = sq.optJSONArray("view_per_star")
                    if (vp != null) {
                        for (i in 0 until vp.length()) {
                            val x = vp.optDouble(i, Double.NaN)
                            if (!x.isNaN() && (viewMax.isNaN() || x > viewMax)) {
                                viewMax = x
                            }
                        }
                    }
                }
                var verdict = 0
                if (!lin.isNaN()) {
                    if (lin > 0.5) verdict = 2
                    else if (lin > 0.20) verdict = 1
                    var baseSq = Double.NaN
                    if (comp.bgOk()) {
                        val ps = prev!!.optJSONObject("sq_step")
                        if (ps != null) baseSq = ps.optDouble("lin_median_x_bg", Double.NaN)
                    } else if (!comp.hasPrev && ref != null) {
                        baseSq = ref.getJSONObject("sq_step").optDouble("lin_x_bg", Double.NaN)
                    }
                    if (verdict == 0 && !baseSq.isNaN() && lin > baseSq + 0.10) verdict = 1
                }
                // v3.1.7 小修⑤: view 层方框门按真机口径再标定。基线锚
                // run11 真机 _view.jpg 实测 (地标星 9.13% / top-20 中位
                // 1.55%, 存 ref.json); 机内读引擎 argb 面, 读数系统性
                // 低于 jpg 口径 (run15 双测: 中位比 ≈0.36), 门限为
                // 口径换算后加余量的绊线值 (推导见 REPORT §29.1⑤),
                // 只升 ⚠ 不判 ❌; 线性门 (0.5×背景) 不变。
                var viewGateMed = Double.NaN
                var viewGateMax = Double.NaN
                if (ref != null) {
                    val rsq = ref.optJSONObject("sq_step")
                    if (rsq != null) {
                        viewGateMed = rsq.optDouble("view_median_gate_pct", Double.NaN)
                        viewGateMax = rsq.optDouble("view_landmark_gate_pct", Double.NaN)
                    }
                }
                var viewOver = false
                if (!view.isNaN() && !viewGateMed.isNaN() && view > viewGateMed) viewOver = true
                if (!viewMax.isNaN() && !viewGateMax.isNaN() && viewMax > viewGateMax) viewOver = true
                if (viewOver && verdict == 0) verdict = 1
                verdict = v.downgrade(verdict, trust("sq_step"))
                if (verdict == 2) v.bad("方框代理") else if (verdict == 1) v.warn("方框代理")
                v.lines.append(String.format(Locale.US,
                        "方框代理： 线性中位 %s×背景 %s%s｜view 中位 %s / 单星最大 %s（真机口径门 %s / %s）%s\n",
                        if (lin.isNaN()) "—" else String.format(Locale.US, "%+.3f", lin),
                        if (lin.isNaN()) "" else v.mark(verdict, true),
                        if (verdict > 0 && !trust("sq_step")) "（仅供参考）" else "",
                        if (view.isNaN()) "—" else fmtPct(view),
                        if (viewMax.isNaN()) "—" else fmtPct(viewMax),
                        if (viewGateMed.isNaN()) "—" else fmtPct(viewGateMed),
                        if (viewGateMax.isNaN()) "—" else fmtPct(viewGateMax),
                        if (viewOver) " ⚠" else ""))
            }

            // ---- 带/暗比 ----
            run {
                val bd = cur.optJSONObject("band_dark")
                val bdv = bd?.optJSONObject("view")
                val bdl = bd?.optJSONObject("linear")
                val va = bdv?.optDouble("A", Double.NaN) ?: Double.NaN
                val la = bdl?.optDouble("A", Double.NaN) ?: Double.NaN
                var verdict = 0
                if (!va.isNaN()) {
                    if (va < 1.8) verdict = 2
                    else if (va < 2.0) verdict = 1
                }
                verdict = v.downgrade(verdict, trust("band_dark"))
                if (verdict == 2) v.bad("带/暗比") else if (verdict == 1) v.warn("带/暗比")
                var prevNote = ""
                if (comp.bgOk() && prev != null) {
                    val pb = prev.optJSONObject("band_dark")
                    val pv = pb?.optJSONObject("view")
                    if (pv != null) {
                        prevNote = String.format(Locale.US, "（上趟 %.3f）", pv.optDouble("A", 0.0))
                    }
                }
                v.lines.append(String.format(Locale.US,
                        "银河带/暗比： view %s%s %s｜线性 %s\n",
                        if (va.isNaN()) "—" else String.format(Locale.US, "%.3f", va),
                        prevNote,
                        if (va.isNaN()) "" else v.mark(verdict, true),
                        if (la.isNaN()) "—" else String.format(Locale.US, "%.3f", la)))
            }

            // ---- 红超额 + 普查代理 ----
            run {
                val rx = cur.optJSONObject("redex")
                val c1 = rx?.optJSONObject("R2C1")
                val c3 = rx?.optJSONObject("R2C3")
                val r1 = c1?.optDouble("R", Double.NaN) ?: Double.NaN
                var verdict = 0
                if (!r1.isNaN()) {
                    if (r1 > 1.0) verdict = 2
                    else if (r1 > 0.85) verdict = 1
                }
                verdict = v.downgrade(verdict, trust("redex"))
                if (verdict == 2) v.bad("红超额") else if (verdict == 1) v.warn("红超额")
                // 普查代理 R2C3: 对上趟相对门 (背景类可比时)
                var verdict3 = 0
                val r3 = c3?.optDouble("R", Double.NaN) ?: Double.NaN
                if (comp.bgOk() && prev != null && c3 != null) {
                    val prx = prev.optJSONObject("redex")
                    val pc3 = prx?.optJSONObject("R2C3")
                    if (pc3 != null) {
                        for (chn in arrayOf("R", "G", "B")) {
                            val cv = c3.optDouble(chn, Double.NaN)
                            val pv = pc3.optDouble(chn, Double.NaN)
                            if (!cv.isNaN() && !pv.isNaN() && cv > pv * 1.5 && cv - pv > 0.2) {
                                verdict3 = 1
                            }
                        }
                    }
                }
                if (verdict3 == 1) v.warn("普查代理")
                v.lines.append(String.format(Locale.US,
                        "红超额 R2C1： %s %s｜普查代理 R2C3 R %s %s\n",
                        if (r1.isNaN()) "—" else fmtPct(r1),
                        if (r1.isNaN()) "" else v.mark(verdict, true),
                        if (r3.isNaN()) "—" else fmtPct(r3),
                        if (verdict3 == 1) "⚠" else "✅"))
            }

            // ---- 色度高频 + 白颗粒 + H 纹理 (噪声类相对门) ----
            run {
                var hfVerdict = 0
                val hf = StringBuilder()
                for (dn in arrayOf("D1", "D4")) {
                    val r = regions.optJSONObject(dn)
                    val chf = r?.optJSONArray("chroma_hf") ?: continue
                    if (hf.isNotEmpty()) hf.append(" / ")
                    hf.append(dn).append(' ')
                            .append(String.format(Locale.US, "%.3f/%.3f",
                                    chf.optDouble(0), chf.optDouble(1)))
                    if (comp.noiseOk() || !comp.hasPrev) {
                        var base: JSONArray? = null
                        if (comp.noiseOk()) {
                            val pr = prev!!.getJSONObject("regions").optJSONObject(dn)
                            base = pr?.optJSONArray("chroma_hf")
                        } else if (ref != null) {
                            base = ref.getJSONObject("chroma_hf").optJSONArray(dn)
                        }
                        if (base != null) {
                            val mul = comp.weakMul(true)
                            for (i in 0..1) {
                                if (chf.optDouble(i) > base.optDouble(i) * (1 + 0.20 * mul)) {
                                    hfVerdict = 1
                                }
                            }
                        }
                    }
                }
                if (hfVerdict == 1) v.warn("色度高频")
                if (hf.isNotEmpty()) {
                    // v3.1.7 小修③: chroma_hf 标 trusted:false 后缀
                    val hfNote = if (hfVerdict == 1 && !trust("chroma_hf"))
                        "（仅供参考）" else ""
                    v.lines.append("色度高频 D1/D4： ").append(hf)
                            .append(if (hfVerdict == 1) " ⚠$hfNote\n" else " ✅\n")
                }
            }
            run {
                var gVerdict = 0
                val g = StringBuilder()
                for (dn in arrayOf("D1", "D4", "D5")) {
                    val r = regions.optJSONObject(dn) ?: continue
                    val gv = r.optDouble("grain_luma_pct", Double.NaN)
                    if (g.isNotEmpty()) g.append(" / ")
                    g.append(String.format(Locale.US, "%.2f", gv))
                    if (comp.noiseOk() || !comp.hasPrev) {
                        var base = Double.NaN
                        if (comp.noiseOk()) {
                            val pr = prev!!.getJSONObject("regions").optJSONObject(dn)
                            if (pr != null) base = pr.optDouble("grain_luma_pct", Double.NaN)
                        } else if (ref != null) {
                            base = ref.getJSONObject("grain_luma").optDouble(dn, Double.NaN)
                        }
                        if (!base.isNaN() && gv > base * (1 + 0.25 * comp.weakMul(true))) {
                            gVerdict = 1
                        }
                    }
                }
                if (gVerdict == 1) v.warn("白颗粒")
                if (g.isNotEmpty()) {
                    v.lines.append("白颗粒 D1/D4/D5： ").append(g).append("% ")
                            .append(if (gVerdict == 1) "⚠\n" else "✅\n")
                }
            }
            run {
                val th = cur.optJSONObject("texture_h")
                if (th != null) {
                    val tc = th.optDouble("chroma", Double.NaN)
                    val tl = th.optDouble("luma", Double.NaN)
                    var verdict = 0
                    if (comp.noiseOk() || !comp.hasPrev) {
                        var bc = Double.NaN
                        var bl = Double.NaN
                        if (comp.noiseOk()) {
                            val pt = prev!!.optJSONObject("texture_h")
                            if (pt != null) {
                                bc = pt.optDouble("chroma", Double.NaN)
                                bl = pt.optDouble("luma", Double.NaN)
                            }
                        } else if (ref != null) {
                            bc = ref.getJSONObject("texture_h").optDouble("chroma", Double.NaN)
                            bl = ref.getJSONObject("texture_h").optDouble("luma", Double.NaN)
                        }
                        val mul = comp.weakMul(true)
                        if (!bc.isNaN() && tc < bc * (1 - 0.15 * mul)) verdict = 1
                        if (!bl.isNaN() && (tl > bl * (1 + 0.10 * mul)
                                        || tl < bl * (1 - 0.10 * mul))) verdict = 1
                    }
                    if (verdict == 1) v.warn("H 区纹理")
                    // v3.1.7 小修③: texture 标 trusted:false 后缀
                    v.lines.append(String.format(Locale.US,
                            "H 区纹理： 色度 %s｜亮度 %s %s%s\n",
                            fmtSci(tc), fmtSci(tl), if (verdict == 1) "⚠" else "✅",
                            if (verdict == 1 && !trust("texture")) "（仅供参考）" else ""))
                }
            }

            // ---- 计数器 (对上趟; 尖峰只报数) ----
            run {
                val cnt = cur.optJSONObject("counters")
                val spike = cnt?.optLong("spike_cleaned", 0) ?: 0
                if (comp.plainOk()) {
                    val pc = prev!!.optJSONObject("counters")
                    val keys = arrayOf("meteor_changed", "meteor_weak_changed", "weak_candidates",
                            "weak_kept_components", "weak_rejected_components",
                            "chroma_managed_px", "chroma_frames", "clip_reconstructed",
                            "star_clip_reconstructed")
                    val fa = cur.getJSONObject("mode_key").optInt("valid_frames")
                    val fb = prev!!.getJSONObject("mode_key").optInt("valid_frames")
                    var diffs = 0
                    if (pc != null && cnt != null) {
                        for (k in keys) {
                            val a = cnt.optLong(k, 0).toDouble()
                            val b = pc.optLong(k, 0).toDouble()
                            val ra = if (fb > 0 && fa != fb) a / Math.max(1, fa) else a
                            val rb = if (fb > 0 && fa != fb) b / Math.max(1, fb) else b
                            val denom = Math.max(1.0, Math.abs(rb))
                            if (Math.abs(ra - rb) / denom > 0.01) diffs++
                        }
                    }
                    if (diffs > 0) {
                        v.warn("计数器")
                        v.lines.append(String.format(Locale.US,
                                "计数器： %d 项与上趟差 >1%% ⚠（尖峰清理 %,d，只报数）\n",
                                diffs, spike))
                    } else {
                        v.lines.append(String.format(Locale.US,
                                "计数器： 与上趟一致 ✅（尖峰清理 %,d，只报数）\n", spike))
                    }
                } else {
                    v.lines.append(String.format(Locale.US,
                            "计数器： 无可比上趟（尖峰清理 %,d，只报数）\n", spike))
                }
            }

            // ---- 总耗时 (相对门) ----
            if (!totalS.isNaN()) {
                var base = Double.NaN
                if (comp.hasPrev && prev!!.has("total_s")) {
                    base = prev!!.optDouble("total_s", Double.NaN)
                } else if (ref != null) {
                    base = ref.optDouble("timing_total_s", Double.NaN)
                }
                if (!base.isNaN() && base > 0 && totalS > base * 1.20) {
                    v.warn("总耗时")
                    v.lines.append(String.format(Locale.US,
                            "总耗时： %.1fs（对照 %.1fs，+%.0f%%）⚠\n",
                            totalS, base, 100.0 * (totalS - base) / base))
                }
            }

            // ---- M31 代理 (实验, 永不判定) ----
            run {
                // v3.1.7 小修③: m31 标 trusted:false, 行尾明示仅供参考
                val m31Note = if (trust("m31")) "" else "，仅供参考"
                val m31 = cur.optJSONObject("m31")
                if (m31 == null) {
                    v.lines.append("M31 圆沟代理（实验）： 本趟未测（降级跳过）\n")
                } else if (m31.isNull("anchor")) {
                    v.lines.append(String.format(Locale.US,
                            "M31 圆沟代理（实验）： 锚点未锁定（可信度 %.2f，只报数%s）\n",
                            m31.optDouble("confidence", 0.0), m31Note))
                } else {
                    val an = m31.optJSONArray("anchor")
                    v.lines.append(String.format(Locale.US,
                            "M31 圆沟代理（实验）： 沟深 min %s，锚点 (%d,%d) 可信度 %.2f（只报数%s）\n",
                            if (m31.isNull("cheb_min")) "—"
                            else String.format(Locale.US, "%.3f", m31.optDouble("cheb_min")),
                            an?.optInt(0) ?: 0,
                            an?.optInt(1) ?: 0,
                            m31.optDouble("confidence", 0.0), m31Note))
                }
            }

            // ---- 组装段 ----
            val sec = StringBuilder()
            val baselineId = ref?.optString("baseline_id", "run14-v315") ?: "run14-v315"
            if (comp.hasPrev && comp.prevRunId.isNotEmpty()) {
                sec.append("\n—— 应用自检（对照上趟 ").append(comp.prevRunId).append("）——\n")
            } else {
                sec.append("\n—— 应用自检（对照基线 ").append(baselineId).append("）——\n")
            }
            if (v.bad == 0 && v.warn == 0) {
                sec.append("自检结论：全部通过 ✅\n")
            } else {
                sec.append(String.format(Locale.US, "自检结论：%d 项越界 ❌ / %d 项注意 ⚠",
                        v.bad, v.warn))
                if (v.badNames.isNotEmpty()) {
                    sec.append("（").append(v.badNames.joinToString("、")).append("）")
                }
                sec.append("\n")
            }
            if (comp.note.isNotEmpty()) sec.append(comp.note).append("\n")
            sec.append(v.lines)
            val skipped = cur.optJSONArray("skipped")
            sec.append(String.format(Locale.US, "自检耗时： %.1fs",
                    cur.optDouble("selfcheck_secs", 0.0)))
            if (skipped != null && skipped.length() > 0) {
                sec.append("（降级跳过 ").append(skipped.length()).append(" 项）")
            }
            sec.append("\n")

            // ---- 存储 (含 verdicts/comparability 段) ----
            val verdicts = JSONObject()
            verdicts.put("bad", v.bad)
            verdicts.put("warn", v.warn)
            verdicts.put("bad_names", JSONArray(v.badNames))
            verdicts.put("warn_names", JSONArray(v.warnNames))
            cur.put("verdicts", verdicts)
            val compJson = JSONObject()
            compJson.put("prev_run_id", comp.prevRunId)
            compJson.put("all_incomparable", comp.allIncomp)
            compJson.put("bg_incomparable", comp.bgIncomp)
            compJson.put("noise_weak", comp.noiseWeak)
            compJson.put("noise_incomparable", comp.noiseIncomp)
            cur.put("comparability", compJson)
            if (!totalS.isNaN()) cur.put("total_s", totalS)
            writeJson(lastFile(ctx), cur)
            writeJson(File(historyDir(ctx), "$runId.json"), cur)
            trimHistory(ctx)
            return sec.toString()
        } catch (t: Throwable) {
            try {
                CrashLog.append("自检处理失败: $t")
            } catch (ignored: Throwable) {
            }
            return "\n应用自检：处理失败"
        }
    }

    // ---------- 打包分享 (§4) ----------

    /** 把若干文件以 STORED 条目打成 zip (CRC 流式计算)。 */
    @Throws(java.io.IOException::class)
    internal fun zipStored(files: List<File?>, names: List<String>, zipFile: File) {
        java.util.zip.ZipOutputStream(FileOutputStream(zipFile)).use { zos ->
            val buf = ByteArray(1 shl 16)
            for (i in files.indices) {
                val f = files[i]
                if (f == null || !f.exists()) continue
                val e = java.util.zip.ZipEntry(names[i])
                e.method = java.util.zip.ZipEntry.STORED
                e.size = f.length()
                e.crc = crc32(f)
                zos.putNextEntry(e)
                FileInputStream(f).use { ins ->
                    while (true) {
                        val n = ins.read(buf)
                        if (n <= 0) break
                        zos.write(buf, 0, n)
                    }
                }
                zos.closeEntry()
            }
        }
    }

    private fun crc32(f: File): Long {
        val crc = java.util.zip.CRC32()
        val buf = ByteArray(1 shl 16)
        FileInputStream(f).use { ins ->
            while (true) {
                val n = ins.read(buf)
                if (n <= 0) break
                crc.update(buf, 0, n)
            }
        }
        return crc.value
    }
}
