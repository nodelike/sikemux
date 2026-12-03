package com.nodelike.sikemux.auth

import android.text.format.DateUtils
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeParseException
import java.time.format.FormatStyle

private val longDay = DateTimeFormatter.ofLocalizedDate(FormatStyle.LONG)

fun instantOf(iso: String): Instant? =
    try {
        Instant.parse(iso)
    } catch (ignored: DateTimeParseException) {
        null
    }

fun dayOf(iso: String): String = instantOf(iso)?.atZone(ZoneId.systemDefault())?.format(longDay) ?: iso

fun agoOf(
    iso: String,
    nowMillis: Long = System.currentTimeMillis(),
): String {
    val at = instantOf(iso)?.toEpochMilli() ?: return "Asked recently"
    if (nowMillis - at < DateUtils.MINUTE_IN_MILLIS) return "Asked just now"
    return "Asked ${DateUtils.getRelativeTimeSpanString(at, nowMillis, DateUtils.MINUTE_IN_MILLIS)}"
}
