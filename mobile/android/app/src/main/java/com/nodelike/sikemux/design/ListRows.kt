package com.nodelike.sikemux.design

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

@Composable
fun SectionLabel(
    text: String,
    modifier: Modifier = Modifier,
    count: Int? = null,
    action: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .fillMaxWidth()
                .padding(top = 18.dp, bottom = SikemuxSpace.s1h, start = SikemuxSpace.s2, end = SikemuxSpace.s2),
    ) {
        Text(
            text = text.uppercase(),
            style = typography.section,
            color = palette.tertiary,
            maxLines = 1,
        )
        if (count != null) {
            Text(
                text = count.toString(),
                style = typography.ui(11f, FontWeight.Medium),
                color = palette.inkDim,
                maxLines = 1,
            )
        }
        Box(
            modifier =
                Modifier
                    .weight(1f)
                    .height(1.dp)
                    .background(palette.ink.copy(alpha = 0.09f)),
        )
        action?.invoke()
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
fun ListRow(
    modifier: Modifier = Modifier,
    title: String? = null,
    name: String? = null,
    lead: String? = null,
    aside: String? = null,
    detail: String? = null,
    place: String? = null,
    under: String? = null,
    dim: Boolean = false,
    detailLines: Int = 1,
    onClick: (() -> Unit)? = null,
    onLongClick: (() -> Unit)? = null,
    mark: (@Composable () -> Unit)? = null,
    end: (@Composable () -> Unit)? = null,
    after: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()

    val handle = name?.let(::formatAgentHandle)
    val primaryLabel = title ?: handle.orEmpty()
    val trailingName = if (title != null) handle else null
    val oneLine = place == null && detail == null && under == null
    val shape = RoundedCornerShape(SikemuxRadius.rowPress)

    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.fillMaxWidth(),
    ) {
        val interactiveModifier =
            if (onClick != null || onLongClick != null) {
                Modifier.combinedClickable(
                    interactionSource = interaction,
                    indication = null,
                    onClick = { onClick?.invoke() },
                    onLongClick = onLongClick,
                )
            } else {
                Modifier
            }

        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .weight(1f)
                    .defaultMinSize(minHeight = if (oneLine) 36.dp else 48.dp)
                    .clip(shape)
                    .background(if (pressed && onClick != null) palette.active else Color.Transparent)
                    .then(interactiveModifier)
                    .padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1h),
        ) {
            if (mark != null) {
                Box(contentAlignment = Alignment.Center, modifier = Modifier.size(20.dp)) {
                    mark()
                }
            }
            ListRowTextColumn(
                primaryLabel = primaryLabel,
                aside = aside,
                place = place,
                detail = detail,
                under = under,
                dim = dim,
                detailLines = detailLines,
                modifier = Modifier.weight(1f),
            )
            ListRowTrailing(
                lead = lead,
                trailingName = trailingName,
                end = end,
            )
        }
        if (after != null) {
            Box(modifier = Modifier.padding(end = SikemuxSpace.s2)) {
                after()
            }
        }
    }
}

private fun formatAgentHandle(raw: String): String = if (raw.startsWith("@")) raw else "@$raw"

@Composable
private fun ListRowTextColumn(
    primaryLabel: String,
    aside: String?,
    place: String?,
    detail: String?,
    under: String?,
    dim: Boolean,
    detailLines: Int,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val secondaryLine =
        when {
            place != null && detail != null -> "$place · $detail"
            place != null -> place
            else -> detail
        }

    Column(
        verticalArrangement = Arrangement.spacedBy(1.dp),
        modifier = modifier,
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                text = primaryLabel,
                style = typography.rowCompact,
                color = if (dim) palette.tertiary else palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (aside != null) {
                Text(
                    text = "  $aside",
                    style = typography.ui(14.5f),
                    color = palette.tertiary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        if (secondaryLine != null) {
            Text(
                text = secondaryLine,
                style = typography.ui(12f),
                color = palette.tertiary,
                maxLines = detailLines,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (under != null) {
            Text(
                text = under,
                style = typography.ui(12f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun ListRowTrailing(
    lead: String?,
    trailingName: String?,
    end: (@Composable () -> Unit)?,
) {
    if (trailingName == null && lead == null && end == null) return
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (lead != null) {
            Text(
                text = "${formatAgentHandle(lead)} ›",
                style = typography.ui(11.5f),
                color = palette.tertiary,
                maxLines = 1,
            )
        }
        if (trailingName != null) {
            Text(
                text = trailingName,
                style = typography.ui(11.5f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.widthIn(max = 110.dp),
            )
        }
        end?.invoke()
    }
}

@Composable
fun SwitchListRow(
    title: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    icon: (@Composable () -> Unit)? = null,
    detail: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.rowPress)

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .fillMaxWidth()
                .padding(top = SikemuxSpace.s2)
                .defaultMinSize(minHeight = 52.dp)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1h),
    ) {
        if (icon != null) {
            CompositionLocalProvider(LocalContentColor provides palette.secondary) {
                icon()
            }
        }
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = title,
                style = typography.ui(15f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            detail?.invoke()
        }
        SikemuxSwitch(
            checked = checked,
            onCheckedChange = onCheckedChange,
            enabled = enabled,
        )
    }
}

@Composable
fun Hairline(
    modifier: Modifier = Modifier,
    color: Color = SikemuxTheme.palette.border,
) {
    val pxHeight = with(LocalDensity.current) { 1f.toDp() }
    Box(
        modifier =
            modifier
                .fillMaxWidth()
                .height(pxHeight)
                .background(color),
    )
}
