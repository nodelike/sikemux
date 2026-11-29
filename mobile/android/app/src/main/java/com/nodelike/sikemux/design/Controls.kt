package com.nodelike.sikemux.design

import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

@Immutable
enum class ButtonKind {
    Primary,
    Neutral,
    Danger,
    Text,
}

@Immutable
private data class ActionButtonColors(
    val fill: Color,
    val border: Color,
    val ink: Color,
)

private fun resolveActionButtonColors(
    kind: ButtonKind,
    palette: SikemuxPalette,
): ActionButtonColors =
    when (kind) {
        ButtonKind.Primary -> ActionButtonColors(palette.ink, palette.ink, palette.ground)
        ButtonKind.Neutral -> ActionButtonColors(palette.raised, palette.border, palette.ink)
        ButtonKind.Danger -> ActionButtonColors(palette.raised, palette.border, palette.danger)
        ButtonKind.Text -> ActionButtonColors(Color.Transparent, Color.Transparent, palette.secondary)
    }

private fun isTactilePressActive(
    pressed: Boolean,
    enabled: Boolean,
    busy: Boolean,
    reduced: Boolean,
): Boolean = pressed && enabled && !busy && !reduced

@Composable
fun ActionButton(
    title: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    kind: ButtonKind = ButtonKind.Neutral,
    busy: Boolean = false,
    enabled: Boolean = true,
    leadingIcon: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale by animateFloatAsState(
        targetValue = if (isTactilePressActive(pressed, enabled, busy, reduced)) 0.985f else 1f,
        animationSpec = SikemuxMotion.tactile(reduced),
        label = "actionButtonScale",
    )
    val colors = resolveActionButtonColors(kind, palette)
    val shape = RoundedCornerShape(SikemuxRadius.row)

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = if (kind == ButtonKind.Text) 44.dp else 50.dp)
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                }
                .alpha(
                    when {
                        !enabled -> 0.5f
                        pressed -> 0.78f
                        else -> 1f
                    },
                )
                .clip(shape)
                .background(colors.fill)
                .border(1.dp, colors.border, shape)
                .clickable(
                    enabled = enabled && !busy,
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = null,
                    onClick = onClick,
                )
                .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CompositionLocalProvider(LocalContentColor provides colors.ink) {
                if (busy) {
                    CircularProgressIndicator(
                        color = colors.ink,
                        strokeWidth = 2.dp,
                        modifier = Modifier.size(18.dp),
                    )
                } else {
                    leadingIcon?.invoke()
                }
            }
            Text(
                text = title,
                style = typography.ui(16f, if (kind == ButtonKind.Text) FontWeight.Medium else FontWeight.SemiBold),
                color = colors.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
fun IconActionButton(
    onClick: () -> Unit,
    contentDescription: String,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    tint: Color = SikemuxTheme.palette.tertiary,
    icon: @Composable () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(44.dp)
                .clip(CircleShape)
                .alpha(
                    when {
                        !enabled -> 0.45f
                        pressed -> 0.7f
                        else -> 1f
                    },
                )
                .clickable(
                    enabled = enabled,
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = null,
                    onClick = onClick,
                )
                .semantics { this.contentDescription = contentDescription },
    ) {
        CompositionLocalProvider(LocalContentColor provides tint) {
            icon()
        }
    }
}

@Composable
fun SikemuxChip(
    title: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    primary: Boolean = false,
    busy: Boolean = false,
    enabled: Boolean = true,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale by animateFloatAsState(
        targetValue = if (isTactilePressActive(pressed, enabled, busy, reduced)) 0.97f else 1f,
        animationSpec = SikemuxMotion.tactile(reduced),
        label = "chipScale",
    )
    val shape = RoundedCornerShape(SikemuxRadius.control)

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .defaultMinSize(minHeight = 32.dp)
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                }
                .alpha(if (busy) 0.6f else 1f)
                .clip(shape)
                .background(if (primary) palette.ink else palette.raised)
                .border(1.dp, if (primary) palette.ink else palette.border, shape)
                .clickable(
                    enabled = enabled && !busy,
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = null,
                    onClick = onClick,
                )
                .padding(horizontal = SikemuxSpace.s3),
    ) {
        Text(
            text = title,
            style = typography.chip,
            color =
                when {
                    !enabled -> palette.inkFaint
                    primary -> palette.ground
                    else -> palette.ink
                },
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
fun SikemuxSwitch(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    val palette = SikemuxTheme.palette
    Switch(
        checked = checked,
        onCheckedChange = onCheckedChange,
        enabled = enabled,
        modifier = modifier,
        colors =
            SwitchDefaults.colors(
                checkedThumbColor = palette.ground,
                checkedTrackColor = palette.live,
                checkedBorderColor = palette.live,
                uncheckedThumbColor = palette.secondary,
                uncheckedTrackColor = palette.sunken,
                uncheckedBorderColor = palette.borderStrong,
            ),
    )
}

@Immutable
data class TrackOption<T>(
    val value: T,
    val label: String,
    val count: Int = 0,
)

@Immutable
data class TrackOptions<T>(
    val items: List<TrackOption<T>>,
)

@Composable
fun <T> SegmentedTrack(
    options: TrackOptions<T>,
    selectedValue: T,
    onSelect: (T) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (options.items.isEmpty()) return
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    val selectedIndex = options.items.indexOfFirst { it.value == selectedValue }.coerceAtLeast(0)
    val outerShape = RoundedCornerShape(SikemuxRadius.control)
    val indicatorShape = RoundedCornerShape(SikemuxRadius.trackItem)

    BoxWithConstraints(
        modifier =
            modifier
                .fillMaxWidth()
                .height(36.dp)
                .clip(outerShape)
                .background(palette.raised.copy(alpha = 0.8f))
                .border(1.dp, palette.border, outerShape)
                .padding(3.dp),
    ) {
        val segmentWidth = maxWidth / options.items.size
        val indicatorOffset by animateDpAsState(
            targetValue = segmentWidth * selectedIndex,
            animationSpec = SikemuxMotion.snappy(reduced),
            label = "trackIndicator",
        )

        Box(
            modifier =
                Modifier
                    .offset(x = indicatorOffset)
                    .width(segmentWidth)
                    .fillMaxHeight()
                    .clip(indicatorShape)
                    .background(palette.active),
        )

        Row(modifier = Modifier.fillMaxSize()) {
            options.items.forEach { option ->
                val isSelected = option.value == selectedValue
                Row(
                    horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h, Alignment.CenterHorizontally),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier =
                        Modifier
                            .weight(1f)
                            .fillMaxHeight()
                            .clip(indicatorShape)
                            .clickable(
                                role = Role.Tab,
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                            ) { onSelect(option.value) }
                            .semantics { selected = isSelected },
                ) {
                    Text(
                        text = option.label,
                        style = typography.meta,
                        color = if (isSelected) palette.ink else palette.tertiary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (option.count > 0) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier =
                                Modifier
                                    .defaultMinSize(minWidth = 16.dp, minHeight = 16.dp)
                                    .clip(CircleShape)
                                    .background(palette.ink)
                                    .padding(horizontal = 5.dp),
                        ) {
                            Text(
                                text = option.count.toString(),
                                style = typography.ui(11f, FontWeight.SemiBold),
                                color = palette.ground,
                                maxLines = 1,
                            )
                        }
                    }
                }
            }
        }
    }
}
