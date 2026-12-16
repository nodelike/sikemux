package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import kotlin.math.max
import kotlin.math.min

internal const val STRIP_GAP_DP = 8f
private const val STRIP_TALLEST_DP = 440f
private const val STRIP_SHORTEST_DP = 140f
private const val WIDE_PICTURE_RATIO = 4f / 3f

@Immutable
internal data class PictureSize(
    val widthDp: Float,
    val heightDp: Float,
)

@Immutable
internal data class StripTile(
    val index: Int,
    val widthDp: Float,
    val heightDp: Float,
)

internal val UNSIZED_PICTURE = PictureSize(widthDp = 320f, heightDp = 120f)

internal fun computeStripRows(
    naturals: List<PictureSize>,
    columnWidthDp: Float,
): List<List<StripTile>> {
    val width = max(columnWidthDp, 0f)
    if (naturals.isEmpty() || width <= 0f) return emptyList()

    val rows = ArrayList<MutableList<Int>>()
    for (index in naturals.indices) {
        val last = rows.lastOrNull()
        if (last != null && spanningHeight(naturals, last + index, width) >= STRIP_SHORTEST_DP) {
            last.add(index)
        } else {
            rows.add(mutableListOf(index))
        }
    }

    return rows.map { row ->
        if (row.size == 1) {
            val index = row[0]
            val sized = loneTileSize(naturals[index], width)
            listOf(StripTile(index = index, widthDp = sized.widthDp, heightDp = sized.heightDp))
        } else {
            val height = rowHeight(naturals, row, width)
            row.map { index ->
                val aspect = aspectOf(naturals[index])
                StripTile(index = index, widthDp = height * aspect, heightDp = height)
            }
        }
    }
}

private fun aspectOf(size: PictureSize): Float = max(size.widthDp, 1f) / max(size.heightDp, 1f)

private fun loneTileSize(
    natural: PictureSize,
    width: Float,
): PictureSize {
    val w = max(natural.widthDp, 1f)
    val h = max(natural.heightDp, 1f)
    val cap = if (aspectOf(natural) >= WIDE_PICTURE_RATIO) Float.POSITIVE_INFINITY else STRIP_TALLEST_DP
    val scale = minOf(width / w, cap / h, 1f)
    return PictureSize(widthDp = w * scale, heightDp = h * scale)
}

private fun spanningHeight(
    naturals: List<PictureSize>,
    indices: List<Int>,
    width: Float,
): Float {
    val gaps = STRIP_GAP_DP * (indices.size - 1).coerceAtLeast(0)
    var aspects = 0f
    for (index in indices) {
        aspects += aspectOf(naturals[index])
    }
    return max(width - gaps, 0f) / max(aspects, 0.01f)
}

private fun rowHeight(
    naturals: List<PictureSize>,
    indices: List<Int>,
    width: Float,
): Float {
    var smallest = STRIP_TALLEST_DP
    for (index in indices) {
        smallest = min(smallest, max(naturals[index].heightDp, 1f))
    }
    return min(spanningHeight(naturals, indices, width), smallest)
}

internal object PictureNaturalSizes {
    private const val MAX_ENTRIES = 256
    private val sizes = LinkedHashMap<String, PictureSize>()

    @Synchronized
    fun get(key: String): PictureSize? = sizes[key]

    @Synchronized
    fun put(
        key: String,
        size: PictureSize,
    ) {
        if (sizes.size >= MAX_ENTRIES && !sizes.containsKey(key)) {
            sizes.clear()
        }
        sizes[key] = size
    }
}
