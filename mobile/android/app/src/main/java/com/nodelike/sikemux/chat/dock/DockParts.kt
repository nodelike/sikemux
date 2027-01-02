package com.nodelike.sikemux.chat.dock

import androidx.compose.animation.animateContentSize
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.chat.transcript.LivingMatrix
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

/** A line in one of the dock's lists. */
val DOCK_ROW = 36.dp

/** A control that stands on its own. */
val DOCK_TOUCH = 48.dp

private val DOCK_CORNER = SikemuxRadius.control

/** One part of the dock: a permission, the calls, or the work going on. */
class DockPart(
    val id: String,
    val body: @Composable () -> Unit,
)

// Stands on the composer's top edge, so it has no bottom line of its own.
@Composable
fun DockFrame(
    parts: List<DockPart>,
    modifier: Modifier = Modifier,
) {
    if (parts.isEmpty()) return
    val palette = SikemuxTheme.palette
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .padding(horizontal = SikemuxSpace.s2)
                .clip(RoundedCornerShape(topStart = DOCK_CORNER, topEnd = DOCK_CORNER))
                .background(palette.composer)
                .openBottomBorder(palette.border)
                .animateContentSize(SikemuxMotion.snappy(SikemuxTheme.reducedMotion)),
    ) {
        parts.forEachIndexed { index, part ->
            key(part.id) {
                Column {
                    if (index > 0) Hairline(color = palette.border)
                    part.body()
                }
            }
        }
    }
}

private fun Modifier.openBottomBorder(color: Color): Modifier =
    drawWithCache {
        val line = 1.dp.toPx()
        val half = line / 2f
        val radius = DOCK_CORNER.toPx() - half
        val right = size.width - half
        val border =
            Path().apply {
                moveTo(half, size.height)
                lineTo(half, half + radius)
                arcTo(Rect(half, half, half + 2f * radius, half + 2f * radius), 180f, 90f, false)
                lineTo(right - radius, half)
                arcTo(Rect(right - 2f * radius, half, right, half + 2f * radius), 270f, 90f, false)
                lineTo(right, size.height)
            }
        onDrawWithContent {
            drawContent()
            drawPath(border, color = color, style = Stroke(width = line))
        }
    }

/** One line of a dock list: a mark, what it is, what it is doing, and what ends it. */
@Composable
internal fun DockRow(
    mark: @Composable () -> Unit,
    modifier: Modifier = Modifier,
    inset: Dp = 0.dp,
    gap: Dp = 10.dp,
    onClick: (() -> Unit)? = null,
    onClickLabel: String? = null,
    content: @Composable RowScope.() -> Unit,
) {
    Row(
        horizontalArrangement = Arrangement.spacedBy(gap),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .fillMaxWidth()
                .then(
                    if (onClick == null) {
                        Modifier
                    } else {
                        Modifier.clickable(onClickLabel = onClickLabel, role = Role.Button, onClick = onClick)
                    },
                ).heightIn(min = DOCK_ROW)
                .padding(start = SikemuxSpace.s3 + inset, end = SikemuxSpace.s3),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(16.dp)) { mark() }
        content()
    }
}

/** A row's name, then what it says about itself in the room left. */
@Composable
internal fun RowScope.DockWords(
    name: String,
    detail: String?,
    nameColor: Color = SikemuxTheme.palette.ink,
    nameWeight: FontWeight = FontWeight.Medium,
    mono: Boolean = false,
) {
    val typography = SikemuxTheme.typography
    Layout(
        modifier = Modifier.weight(1f),
        content = {
            Text(
                text = name,
                style = if (mono) typography.mono(12.5f) else typography.ui(13.5f, nameWeight),
                color = nameColor,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (detail != null) {
                Text(
                    text = detail,
                    style = typography.ui(12.5f),
                    color = SikemuxTheme.palette.tertiary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        },
    ) { texts, room ->
        // A name takes at most half the row when something follows it.
        val loose = room.copy(minWidth = 0, minHeight = 0)
        val gap = SikemuxSpace.s2.roundToPx()
        val first = texts[0].measure(loose.copy(maxWidth = if (texts.size > 1) room.maxWidth / 2 else room.maxWidth))
        val rest = (room.maxWidth - first.width - gap).coerceAtLeast(0)
        val second = texts.getOrNull(1)?.measure(loose.copy(maxWidth = rest))
        val height = maxOf(first.height, second?.height ?: 0)
        layout(room.maxWidth, height) {
            first.placeRelative(0, (height - first.height) / 2)
            second?.placeRelative(first.width + gap, (height - second.height) / 2)
        }
    }
}

@Composable
internal fun DockMeta(
    text: String,
    color: Color = SikemuxTheme.palette.tertiary,
) {
    Text(
        text = text,
        style = SikemuxTheme.typography.ui(12f).copy(fontFeatureSettings = "tnum"),
        color = color,
        maxLines = 1,
    )
}

/** A small button at the end of a dock row: drawn short, pressed across the row's whole height. */
@Composable
internal fun DockAction(
    label: String,
    onClick: () -> Unit,
    busy: Boolean = false,
    quiet: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.trackItem)
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .defaultMinSize(minWidth = DOCK_TOUCH, minHeight = DOCK_ROW)
                .clickable(enabled = !busy, role = Role.Button, onClick = onClick),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .defaultMinSize(minWidth = DOCK_TOUCH, minHeight = 26.dp)
                    .alpha(if (busy) 0.5f else 1f)
                    .then(if (quiet) Modifier else Modifier.border(1.dp, palette.borderStrong, shape))
                    .padding(horizontal = SikemuxSpace.s2),
        ) {
            if (busy) {
                LivingMatrix()
            } else {
                Text(
                    text = label,
                    style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium),
                    color = if (quiet) palette.tertiary else palette.secondary,
                    maxLines = 1,
                )
            }
        }
    }
}
