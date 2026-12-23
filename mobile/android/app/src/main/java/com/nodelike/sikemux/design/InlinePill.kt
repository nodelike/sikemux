package com.nodelike.sikemux.design

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFontFamilyResolver
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.Placeholder
import androidx.compose.ui.text.PlaceholderVerticalAlign
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import java.util.concurrent.ConcurrentHashMap
import kotlin.math.ceil
import androidx.compose.foundation.text.appendInlineContent as composeAppendInlineContent

internal val PILL_START_PADDING = 4.dp
internal val PILL_END_PADDING = 6.dp
internal val PILL_VERTICAL_PADDING = 2.dp
internal val PILL_GAP = 5.dp
internal val PILL_MARK_SIZE = 15.dp
internal val PILL_MAX_WIDTH = 260.dp
private val PILL_VERTICAL_CHROME = 8.dp
internal val PILL_SAFETY_SLOP = 2.dp
private const val AGENT_PILL_TEXT_SP = 12.5f
private const val IMAGE_PILL_TEXT_SP = 12.5f
private const val PILL_CACHE_MAX = 256

val LocalInlinePillSizer = staticCompositionLocalOf<InlinePillSizer?> { null }

@Composable
fun rememberInlinePillSizer(typography: SikemuxTypography = SikemuxTheme.typography): InlinePillSizer {
    val measurer = rememberTextMeasurer(cacheSize = 64)
    val density = LocalDensity.current
    val fontFamilyResolver = LocalFontFamilyResolver.current
    val layoutDirection = LocalLayoutDirection.current
    return remember(measurer, density, fontFamilyResolver, layoutDirection, typography) {
        InlinePillSizer(density, typography) { text, style ->
            measurer.measure(
                text = text,
                style = style,
                maxLines = 1,
                softWrap = false,
            ).size
        }
    }
}

@Composable
fun currentInlinePillSizer(): InlinePillSizer = LocalInlinePillSizer.current ?: rememberInlinePillSizer()

@Stable
class InlinePillSizer(
    private val density: Density,
    private val typography: SikemuxTypography,
    private val measureText: (text: String, style: TextStyle) -> IntSize,
) {
    private data class Key(
        val label: String,
        val title: String?,
        val textSizeSp: Float,
        val hasMark: Boolean,
        val maxWidthDp: Float,
    )

    private val cache = ConcurrentHashMap<Key, Placeholder>()
    private val pathChips = ConcurrentHashMap<String, Placeholder>()

    fun agentPlaceholder(
        agentName: String,
        maxWidthDp: Float = PILL_MAX_WIDTH.value,
    ): Placeholder =
        placeholder(
            label = formatAgentPillLabel(agentName),
            title = null,
            textSizeSp = AGENT_PILL_TEXT_SP,
            hasMark = true,
            maxWidthDp = maxWidthDp,
        )

    fun imagePlaceholder(
        index: Int,
        maxWidthDp: Float = PILL_MAX_WIDTH.value,
    ): Placeholder =
        placeholder(
            label = "Image #$index",
            title = null,
            textSizeSp = IMAGE_PILL_TEXT_SP,
            hasMark = true,
            maxWidthDp = maxWidthDp,
        )

    fun placeholder(
        label: String,
        title: String? = null,
        textSizeSp: Float = AGENT_PILL_TEXT_SP,
        hasMark: Boolean = true,
        maxWidthDp: Float = PILL_MAX_WIDTH.value,
    ): Placeholder {
        val key = Key(label, title, textSizeSp, hasMark, maxWidthDp)
        cache[key]?.let { return it }
        val measured = measure(label, title, textSizeSp, hasMark, maxWidthDp)
        if (cache.size >= PILL_CACHE_MAX) cache.clear()
        cache[key] = measured
        return measured
    }

    fun pathPlaceholder(name: String): Placeholder {
        pathChips[name]?.let { return it }
        val measured =
            with(density) {
                val text = measureText(name, typography.pathChip())
                val chromePx =
                    PATH_CHIP_START_PADDING.roundToPx() + PATH_CHIP_END_PADDING.roundToPx() +
                        PATH_CHIP_ICON_SIZE.roundToPx() + PILL_GAP.roundToPx() + PILL_SAFETY_SLOP.roundToPx()
                Placeholder(
                    width = (chromePx + text.width).coerceAtMost(PILL_MAX_WIDTH.roundToPx()).toSp(),
                    height = maxOf(PATH_CHIP_HEIGHT.roundToPx(), text.height + PILL_SAFETY_SLOP.roundToPx()).toSp(),
                    placeholderVerticalAlign = PlaceholderVerticalAlign.TextCenter,
                )
            }
        if (pathChips.size >= PILL_CACHE_MAX) pathChips.clear()
        pathChips[name] = measured
        return measured
    }

    fun iconPlaceholder(
        widthEm: Float = 1.08f,
        heightEm: Float = 0.90f,
    ): Placeholder =
        Placeholder(
            width = widthEm.em,
            height = heightEm.em,
            placeholderVerticalAlign = PlaceholderVerticalAlign.TextCenter,
        )

    private fun measure(
        label: String,
        title: String?,
        textSizeSp: Float,
        hasMark: Boolean,
        maxWidthDp: Float,
    ): Placeholder =
        with(density) {
            val labelSize = measureText(label, typography.inlinePillStyle(textSizeSp, FontWeight.Medium))
            val titleSize = title?.let { measureText(it, typography.inlinePillStyle(textSizeSp, FontWeight.Normal)) }
            val fixedChromePx =
                PILL_START_PADDING.roundToPx() +
                    PILL_END_PADDING.roundToPx() +
                    (if (hasMark) PILL_MARK_SIZE.roundToPx() else 0) +
                    (((if (hasMark) 1 else 0) + (if (title != null) 1 else 0)) * PILL_GAP.roundToPx()) +
                    PILL_SAFETY_SLOP.roundToPx()
            val rawWidthPx = fixedChromePx + labelSize.width + (titleSize?.width ?: 0)
            val widthPx = rawWidthPx.coerceAtMost(maxWidthDp.dp.roundToPx())
            val textHeightPx = maxOf(labelSize.height, titleSize?.height ?: 0)
            val verticalPadPx = (PILL_VERTICAL_PADDING * 2).roundToPx()
            val minHeightPx = inlinePillMinHeight(textSizeSp, this).roundToPx()
            val heightPx = maxOf(minHeightPx, textHeightPx + verticalPadPx)
            Placeholder(
                width = widthPx.toSp(),
                height = heightPx.toSp(),
                placeholderVerticalAlign = PlaceholderVerticalAlign.TextCenter,
            )
        }

    companion object {
        val Fallback: InlinePillSizer = fallback(Density(density = 1f, fontScale = 1f))

        fun fallback(
            density: Density,
            typography: SikemuxTypography = SikemuxTypography.Default,
        ): InlinePillSizer =
            InlinePillSizer(density, typography) { text, style ->
                with(density) {
                    val sizePx = style.fontSize.toPx()
                    val widthPx = ceil(estimateTextWidthPx(text, sizePx, style.fontWeight)).toInt()
                    val heightPx = ceil(sizePx * 1.25f).toInt()
                    IntSize(widthPx, heightPx)
                }
            }
    }
}

private const val WIDE_GLYPHS = "@WMmw"
private const val NARROW_GLYPHS = "ilI1., "

private fun estimateTextWidthPx(
    text: String,
    fontSizePx: Float,
    weight: FontWeight?,
): Float {
    val weightFactor = if (weight != null && weight >= FontWeight.Medium) 1.04f else 1.0f
    var ems = 0f
    for (ch in text) {
        ems +=
            when {
                ch in WIDE_GLYPHS || ch.code > 0x7F -> 0.95f
                ch.isUpperCase() || ch == '#' -> 0.72f
                ch in NARROW_GLYPHS -> 0.36f
                else -> 0.62f
            }
    }
    return ems * fontSizePx * weightFactor
}

private fun formatAgentPillLabel(agentName: String): String =
    if (agentName.startsWith("@")) agentName else "@$agentName"

private fun SikemuxTypography.inlinePillStyle(
    sizeSp: Float,
    weight: FontWeight,
): TextStyle =
    ui(sizeSp, weight).copy(
        fontStyle = FontStyle.Normal,
        letterSpacing = 0.sp,
    )

private fun inlinePillMinHeight(
    textSizeSp: Float,
    density: Density,
): Dp =
    with(density) {
        maxOf((textSizeSp + 8f).dp, textSizeSp.sp.toDp() + PILL_VERTICAL_CHROME)
    }

@Composable
fun InlinePill(
    label: String,
    modifier: Modifier = Modifier,
    title: String? = null,
    textSizeSp: Float = 13f,
    onClick: (() -> Unit)? = null,
    mark: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val density = LocalDensity.current
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val pillShape = RoundedCornerShape(SikemuxRadius.inlinePill)
    val accessibleLabel = if (title != null) "$label $title" else label
    val minHeight = inlinePillMinHeight(textSizeSp, density)

    Row(
        horizontalArrangement = Arrangement.spacedBy(PILL_GAP),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .heightIn(min = minHeight)
                .widthIn(max = PILL_MAX_WIDTH)
                .clip(pillShape)
                .background(if (pressed && onClick != null) palette.borderStrong else palette.active)
                .then(
                    if (onClick != null) {
                        Modifier.clickable(
                            role = Role.Button,
                            interactionSource = interaction,
                            indication = null,
                            onClick = onClick,
                        )
                    } else {
                        Modifier
                    },
                )
                .semantics(mergeDescendants = true) { contentDescription = accessibleLabel }
                .padding(
                    start = PILL_START_PADDING,
                    end = PILL_END_PADDING,
                    top = PILL_VERTICAL_PADDING,
                    bottom = PILL_VERTICAL_PADDING,
                ),
    ) {
        if (mark != null) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.size(PILL_MARK_SIZE)) {
                mark()
            }
        }
        Text(
            text = label,
            style = typography.inlinePillStyle(textSizeSp, FontWeight.Medium),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (title != null) {
            Text(
                text = title,
                style = typography.inlinePillStyle(textSizeSp, FontWeight.Normal),
                color = palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
fun ImageInlinePill(
    index: Int,
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)? = null,
    thumbnail: (@Composable () -> Unit)? = null,
) {
    InlinePill(
        label = "Image #$index",
        textSizeSp = IMAGE_PILL_TEXT_SP,
        onClick = onClick,
        mark = thumbnail,
        modifier = modifier,
    )
}

@Composable
fun AgentInlinePill(
    agentName: String,
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)? = null,
    mark: (@Composable () -> Unit)? = null,
) {
    InlinePill(
        label = formatAgentPillLabel(agentName),
        textSizeSp = AGENT_PILL_TEXT_SP,
        onClick = onClick,
        mark = mark,
        modifier = modifier,
    )
}

// Compose throws on an empty alternate text, which icon-only inlines would otherwise pass.
fun AnnotatedString.Builder.appendInline(
    id: String,
    alternateText: String,
) = composeAppendInlineContent(id, alternateText.ifEmpty { "\uFFFC" })
