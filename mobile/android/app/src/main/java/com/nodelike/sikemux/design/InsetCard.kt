package com.nodelike.sikemux.design

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

@Composable
fun InsetSectionLabel(
    text: String,
    modifier: Modifier = Modifier,
    first: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Text(
        text = text.uppercase(),
        style = typography.ui(10.5f, FontWeight.SemiBold).copy(letterSpacing = 0.85.sp),
        color = palette.inkFaint,
        maxLines = 1,
        modifier =
            modifier
                .fillMaxWidth()
                .padding(
                    start = 6.dp,
                    end = 6.dp,
                    top = if (first) 2.dp else 14.dp,
                    bottom = 6.dp,
                ),
    )
}

@Composable
fun InsetCard(
    modifier: Modifier = Modifier,
    content: @Composable ColumnScope.() -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.card)
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape),
        content = content,
    )
}

@Composable
fun InsetDivider(
    modifier: Modifier = Modifier,
    insetStart: Dp = 44.dp,
) {
    val palette = SikemuxTheme.palette
    val pxHeight = with(LocalDensity.current) { 1f.toDp() }
    Box(
        modifier =
            modifier
                .fillMaxWidth()
                .padding(start = insetStart)
                .height(pxHeight)
                .background(palette.border),
    )
}

@Composable
fun InsetActionRow(
    title: String,
    modifier: Modifier = Modifier,
    titleColor: Color = SikemuxTheme.palette.ink,
    enabled: Boolean = true,
    onClick: (() -> Unit)? = null,
    icon: (@Composable () -> Unit)? = null,
    detail: (@Composable () -> Unit)? = null,
    end: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()

    val clickModifier =
        if (onClick != null) {
            Modifier.clickable(
                enabled = enabled,
                role = Role.Button,
                interactionSource = interaction,
                indication = null,
                onClick = onClick,
            )
        } else {
            Modifier
        }

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 46.dp)
                .background(if (pressed && onClick != null && enabled) palette.active else Color.Transparent)
                .then(clickModifier)
                .alpha(if (enabled) 1f else 0.55f)
                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s2h),
    ) {
        if (icon != null) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.size(18.dp)) {
                CompositionLocalProvider(LocalContentColor provides palette.secondary) {
                    icon()
                }
            }
        }
        Column(
            verticalArrangement = Arrangement.spacedBy(2.dp),
            modifier = Modifier.weight(1f),
        ) {
            Text(
                text = title,
                style = typography.rowCompact,
                color = titleColor,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            detail?.invoke()
        }
        end?.invoke()
    }
}

@Composable
fun InsetSwitchRow(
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

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 46.dp)
                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s2),
    ) {
        if (icon != null) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.size(18.dp)) {
                CompositionLocalProvider(LocalContentColor provides palette.secondary) {
                    icon()
                }
            }
        }
        Column(
            verticalArrangement = Arrangement.spacedBy(2.dp),
            modifier = Modifier.weight(1f),
        ) {
            Text(
                text = title,
                style = typography.rowCompact,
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
