package com.muse.starfieldstacker

/**
 * 纯函数：为 RAW 解码阶段估算安全 worker 上限。
 * 返回 0 表示预算允许沿用 Rust 自动并行（当前自动上限 8）；1..7 表示
 * 需要把解码 worker 限制在预算范围内。Rust 自动线程上限变化时需同步调整此处。
 */
internal fun rawDecodeWorkerLimit(
    width: Int,
    height: Int,
    availableBytes: Long,
    totalBytes: Long
): Int {
    if (width <= 0 || height <= 0 || availableBytes < 0L || totalBytes < 0L) return 0
    // Int 尺寸的乘积可放入 Long，但后续乘 5 仍可能溢出；饱和运算
    // 确保极端/损坏尺寸只会保守地降低并发，不会得到负工作集。
    val pixels = width.toLong() * height.toLong()
    val workerBytes = (pixels * 5L).let { product ->
        if (product < 0L || pixels > Long.MAX_VALUE / 5L) Long.MAX_VALUE
        else (product / 2L).coerceAtLeast(64L * 1024L * 1024L)
    }
    val reserveBytes = maxOf(768L * 1024L * 1024L, totalBytes / 8L)
    val usableBytes = (availableBytes - reserveBytes).coerceAtLeast(0L)
    val decodeBudget = minOf(1024L * 1024L * 1024L, usableBytes / 2L)
    val workers = if (workerBytes == Long.MAX_VALUE) 1
        else (decodeBudget / workerBytes).coerceIn(1L, 8L).toInt()
    // Rust linear::par_threads_decode() 自动上限为 6/8，内存充足时可到 8。
    // 只有估算预算低于该自动上限时才覆盖，避免“预算刚好允许 6 worker”
    // 却返回 0、意外放开 Rust 自动 8 worker 的反向失效。
    return if (workers < 8) workers else 0
}
