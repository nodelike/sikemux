package com.nodelike.sikemux.artifacts

sealed interface ByteRange {
    data class Bounded(val start: Long, val endInclusive: Long) : ByteRange

    data class OpenEnded(val start: Long) : ByteRange

    data class Suffix(val count: Long) : ByteRange
}

data class ResolvedRange(
    val start: Long,
    val endInclusive: Long,
    val totalSize: Long,
) {
    val contentLength: Long get() = endInclusive - start + 1L
    val contentRangeHeader: String get() = "bytes $start-$endInclusive/$totalSize"
}

sealed interface RangeOutcome {
    data class Full(val totalSize: Long) : RangeOutcome

    data class Partial(val range: ResolvedRange) : RangeOutcome

    data class Unsatisfiable(val totalSize: Long) : RangeOutcome
}

object ArtifactRange {
    fun parse(header: String?): ByteRange? {
        val trimmed = header?.trim()?.takeIf { it.isNotEmpty() } ?: return null
        if (!trimmed.startsWith("bytes=", ignoreCase = true)) return null
        val spec = trimmed.substring("bytes=".length).trim()
        if (spec.isEmpty() || spec.contains(',')) return null
        val dash = spec.indexOf('-')
        if (dash < 0) return null
        val startPart = spec.substring(0, dash).trim()
        val endPart = spec.substring(dash + 1).trim()
        return parseParts(startPart, endPart)
    }

    fun resolve(
        header: String?,
        totalSize: Long,
    ): RangeOutcome {
        if (header.isNullOrBlank()) return RangeOutcome.Full(totalSize)
        val parsed = parse(header) ?: return RangeOutcome.Full(totalSize)
        if (totalSize <= 0L) return RangeOutcome.Unsatisfiable(0L)
        return when (parsed) {
            is ByteRange.Bounded -> resolveBounded(parsed.start, parsed.endInclusive, totalSize)
            is ByteRange.OpenEnded -> resolveOpenEnded(parsed.start, totalSize)
            is ByteRange.Suffix -> resolveSuffix(parsed.count, totalSize)
        }
    }

    fun statusCode(outcome: RangeOutcome): Int =
        when (outcome) {
            is RangeOutcome.Full -> STATUS_OK
            is RangeOutcome.Partial -> STATUS_PARTIAL
            is RangeOutcome.Unsatisfiable -> STATUS_UNSATISFIABLE
        }

    fun reasonPhrase(outcome: RangeOutcome): String =
        when (outcome) {
            is RangeOutcome.Full -> "OK"
            is RangeOutcome.Partial -> "Partial Content"
            is RangeOutcome.Unsatisfiable -> "Range Not Satisfiable"
        }

    fun headers(
        outcome: RangeOutcome,
        contentType: String,
        etag: String? = null,
    ): Map<String, String> =
        buildMap {
            put("Accept-Ranges", "bytes")
            put("Cache-Control", "no-cache")
            put("Content-Type", contentType)
            if (!etag.isNullOrBlank()) put("ETag", etag)
            when (outcome) {
                is RangeOutcome.Full -> put("Content-Length", outcome.totalSize.toString())
                is RangeOutcome.Partial -> {
                    put("Content-Range", outcome.range.contentRangeHeader)
                    put("Content-Length", outcome.range.contentLength.toString())
                }
                is RangeOutcome.Unsatisfiable -> {
                    put("Content-Range", "bytes */${outcome.totalSize}")
                    put("Content-Length", "0")
                }
            }
        }

    fun mimeOnly(contentType: String): String = contentType.substringBefore(';').trim().ifEmpty { DEFAULT_MIME }

    fun charsetOf(contentType: String): String? {
        val params = contentType.substringAfter(';', "").trim()
        if (params.isEmpty()) return null
        return params.split(';')
            .map { it.trim() }
            .firstOrNull { it.startsWith("charset=", ignoreCase = true) }
            ?.substringAfter('=')
            ?.trim()
            ?.takeIf { it.isNotEmpty() }
    }

    private fun parseParts(
        startPart: String,
        endPart: String,
    ): ByteRange? {
        if (startPart.isEmpty()) {
            val count = endPart.toLongOrNull()?.takeIf { it > 0L } ?: return null
            return ByteRange.Suffix(count)
        }
        val start = startPart.toLongOrNull()?.takeIf { it >= 0L } ?: return null
        if (endPart.isEmpty()) return ByteRange.OpenEnded(start)
        val end = endPart.toLongOrNull()?.takeIf { it >= start } ?: return null
        return ByteRange.Bounded(start, end)
    }

    private fun resolveBounded(
        start: Long,
        endInclusive: Long,
        totalSize: Long,
    ): RangeOutcome {
        if (start >= totalSize) return RangeOutcome.Unsatisfiable(totalSize)
        val clampedEnd = minOf(endInclusive, totalSize - 1L)
        return RangeOutcome.Partial(ResolvedRange(start, clampedEnd, totalSize))
    }

    private fun resolveOpenEnded(
        start: Long,
        totalSize: Long,
    ): RangeOutcome {
        if (start >= totalSize) return RangeOutcome.Unsatisfiable(totalSize)
        return RangeOutcome.Partial(ResolvedRange(start, totalSize - 1L, totalSize))
    }

    private fun resolveSuffix(
        count: Long,
        totalSize: Long,
    ): RangeOutcome {
        val start = maxOf(0L, totalSize - count)
        return RangeOutcome.Partial(ResolvedRange(start, totalSize - 1L, totalSize))
    }

    private const val STATUS_OK = 200
    private const val STATUS_PARTIAL = 206
    private const val STATUS_UNSATISFIABLE = 416
    private const val DEFAULT_MIME = "application/octet-stream"
}
