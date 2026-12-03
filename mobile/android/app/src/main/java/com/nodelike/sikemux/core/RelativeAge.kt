package com.nodelike.sikemux.core

import kotlin.math.max

fun formatAgeShort(
    atMs: Long,
    nowMs: Long = System.currentTimeMillis(),
): String {
    val diffSec = max(0L, (nowMs - atMs) / 1_000L)
    return when {
        diffSec < 60L -> "now"
        diffSec < 3_600L -> "${diffSec / 60L}m"
        diffSec < 86_400L -> "${diffSec / 3_600L}h"
        diffSec < 7L * 86_400L -> "${diffSec / 86_400L}d"
        else -> "${diffSec / (7L * 86_400L)}w"
    }
}
