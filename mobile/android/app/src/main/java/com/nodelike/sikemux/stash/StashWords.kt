package com.nodelike.sikemux.stash

import java.util.Locale

private val SCHEME = Regex("^[a-z]+://", RegexOption.IGNORE_CASE)
private const val KILO = 1024.0

fun siteOf(url: String): String = url.replace(SCHEME, "").split('/', '?', '#').firstOrNull() ?: url

fun formatBytes(bytes: Long): String {
    if (bytes < KILO) return "$bytes B"
    val units = listOf("KB", "MB", "GB")
    var value = bytes / KILO
    var unit = 0
    while (value >= KILO && unit < units.lastIndex) {
        value /= KILO
        unit++
    }
    return if (value < 10) {
        String.format(
            Locale.US,
            "%.1f %s",
            value,
            units[unit],
        )
    } else {
        "${value.toInt()} ${units[unit]}"
    }
}
