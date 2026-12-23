package com.nodelike.sikemux.design

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

internal val PATH_CHIP_HEIGHT = 21.dp
internal val PATH_CHIP_START_PADDING = 5.dp
internal val PATH_CHIP_END_PADDING = 7.dp
internal val PATH_CHIP_ICON_SIZE = 12.dp

internal fun SikemuxTypography.pathChip(): TextStyle = mono(12f).copy(letterSpacing = 0.sp)

@Composable
fun PathChip(
    name: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val shape = RoundedCornerShape(SikemuxRadius.inlinePill)
    Row(
        horizontalArrangement = Arrangement.spacedBy(PILL_GAP),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .heightIn(min = PATH_CHIP_HEIGHT)
                .widthIn(max = PILL_MAX_WIDTH)
                .clip(shape)
                .background(if (pressed) palette.borderStrong else palette.raised)
                .border(1.dp, palette.borderStrong, shape)
                .clickable(role = Role.Button, interactionSource = interaction, indication = null, onClick = onClick)
                .padding(start = PATH_CHIP_START_PADDING, end = PATH_CHIP_END_PADDING),
    ) {
        BrandMark(vector = PhoneIcons.File, size = PATH_CHIP_ICON_SIZE, tint = palette.tertiary)
        Text(
            text = name,
            style = SikemuxTheme.typography.pathChip(),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
