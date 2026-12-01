package com.nodelike.sikemux.design

import androidx.compose.ui.text.PlaceholderVerticalAlign
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.sp
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import kotlin.math.ceil

class InlinePillSizerTest {
    @Test
    fun agentPlaceholderFitsMeasuredTextAndChromeAcrossFontScales() {
        val names = listOf("@Zeno", "@Chief", "@Hanami", "@Hatchan", "@Matsukaze")
        val cases =
            listOf(
                Density(density = 1f, fontScale = 1f),
                Density(density = 3f, fontScale = 0.85f),
                Density(density = 3f, fontScale = 1f),
                Density(density = 3f, fontScale = 1.3f),
                Density(density = 2.75f, fontScale = 2f),
            )

        for (density in cases) {
            val sizer =
                InlinePillSizer(density, SikemuxTypography.Default) { text, style ->
                    with(density) {
                        val px = style.fontSize.toPx()
                        IntSize(ceil(text.length * px * 0.78f).toInt(), ceil(px * 1.25f).toInt())
                    }
                }
            val chromePx =
                with(density) {
                    PILL_START_PADDING.roundToPx() +
                        PILL_MARK_SIZE.roundToPx() +
                        PILL_GAP.roundToPx() +
                        PILL_END_PADDING.roundToPx()
                }
            for (name in names) {
                val placeholder = sizer.agentPlaceholder(name)
                val resolvedWidthPx = with(density) { placeholder.width.toPx() }
                val resolvedHeightPx = with(density) { placeholder.height.toPx() }
                val fontSizePx = with(density) { 12.5.sp.toPx() }
                val textWidthPx = ceil(name.length * fontSizePx * 0.78f).toInt()
                val textHeightPx = ceil(fontSizePx * 1.25f).toInt()
                val minVerticalPx = textHeightPx + with(density) { (PILL_VERTICAL_PADDING * 2).roundToPx() }
                val minMarkPx = with(density) { (PILL_MARK_SIZE + PILL_VERTICAL_PADDING * 2).roundToPx() }

                assertEquals(PlaceholderVerticalAlign.TextCenter, placeholder.placeholderVerticalAlign)
                assertTrue(
                    resolvedWidthPx >= textWidthPx + chromePx,
                    "Expected $name at $density ($resolvedWidthPx px) >= ${textWidthPx + chromePx} px",
                )
                assertTrue(
                    resolvedHeightPx >= maxOf(minVerticalPx, minMarkPx),
                    "Expected $name height at $density ($resolvedHeightPx px) >= ${maxOf(minVerticalPx, minMarkPx)} px",
                )
            }
        }
    }

    @Test
    fun capsOnlyExtremelyLongLabelsAtMaxPillWidth() {
        val density = Density(density = 3f, fontScale = 1f)
        val sizer =
            InlinePillSizer(density, SikemuxTypography.Default) { text, _ ->
                IntSize(text.length * 30, 48)
            }

        val capped = sizer.agentPlaceholder("@ExtremelyLongAgentNameThatExceedsThePillMaximumWidth")
        val resolvedWidthDp = with(density) { capped.width.toDp() }

        assertEquals(PILL_MAX_WIDTH.value, resolvedWidthDp.value, 0.5f)
    }

    @Test
    fun includesSecondGapWhenTitleIsPresentAndCachesRepeatedLookups() {
        val density = Density(density = 2f, fontScale = 1f)
        var calls = 0
        val sizer =
            InlinePillSizer(density, SikemuxTypography.Default) { text, _ ->
                calls++
                IntSize(text.length * 16, 30)
            }

        val withoutTitle = sizer.placeholder(label = "#42", title = null, hasMark = true)
        val withTitle = sizer.placeholder(label = "#42", title = "Fix pill", hasMark = true)
        val cached = sizer.placeholder(label = "#42", title = "Fix pill", hasMark = true)

        assertEquals(withTitle, cached)
        assertEquals(3, calls)
        val deltaPx = with(density) { withTitle.width.toPx() - withoutTitle.width.toPx() }
        val expectedDeltaPx = with(density) { PILL_GAP.roundToPx() + ("Fix pill".length * 16) }
        assertEquals(expectedDeltaPx.toFloat(), deltaPx, 0.5f)
    }
}
