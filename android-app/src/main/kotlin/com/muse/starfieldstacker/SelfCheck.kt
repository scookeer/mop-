package com.muse.starfieldstacker

import android.content.Context
import org.json.JSONObject
import java.io.File

/**
 * Kotlin-facing API for the application self-check subsystem.
 *
 * This is intentionally a compatibility facade for the v3.1.7 implementation:
 * verdict thresholds, baseline handling, history format and ZIP packaging remain
 * in SelfCheckJudge until they can be migrated with regression fixtures.
 */
object SelfCheck {
    @JvmStatic
    fun dir(ctx: Context): File = SelfCheckJudge.dir(ctx)

    @JvmStatic
    fun lastFile(ctx: Context): File = SelfCheckJudge.lastFile(ctx)

    @JvmStatic
    fun historyDir(ctx: Context): File = SelfCheckJudge.historyDir(ctx)

    @JvmStatic
    fun loadRef(ctx: Context): JSONObject? = SelfCheckJudge.loadRef(ctx)

    @JvmStatic
    fun process(ctx: Context, engineJson: String?, summary: String?, runId: String?): String =
        SelfCheckJudge.process(ctx, engineJson, summary, runId)

    @JvmStatic
    @Throws(java.io.IOException::class)
    fun zipStored(files: List<File>, names: List<String>, zipFile: File) =
        SelfCheckJudge.zipStored(files, names, zipFile)
}
