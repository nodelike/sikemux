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
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetState
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SikemuxSheet(
    onDismissRequest: () -> Unit,
    modifier: Modifier = Modifier,
    sheetState: SheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
    content: @Composable ColumnScope.() -> Unit,
) {
    val palette = SikemuxTheme.palette
    PauseBackdropEffect(active = true)

    ModalBottomSheet(
        onDismissRequest = onDismissRequest,
        sheetState = sheetState,
        modifier = modifier,
        shape = RoundedCornerShape(topStart = SikemuxRadius.sheet, topEnd = SikemuxRadius.sheet),
        containerColor = palette.overlay,
        contentColor = palette.ink,
        scrimColor = Color(0x9E09090B),
        dragHandle = {
            Box(
                modifier =
                    Modifier
                        .padding(top = SikemuxSpace.s2, bottom = SikemuxSpace.s3)
                        .size(width = 36.dp, height = 5.dp)
                        .clip(CircleShape)
                        .background(palette.borderStrong),
            )
        },
    ) {
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = SikemuxSpace.s4)
                    .navigationBarsPadding()
                    .padding(bottom = SikemuxSpace.s3),
            content = content,
        )
    }
}

@Composable
fun SheetLabel(
    text: String,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography

    Text(
        text = text,
        style = typography.label,
        color = palette.tertiary,
        modifier =
            modifier
                .fillMaxWidth()
                .padding(
                    top = SikemuxSpace.s3h,
                    bottom = SikemuxSpace.s2,
                    start = SikemuxSpace.s1h,
                    end = SikemuxSpace.s1h,
                ),
    )
}

@Composable
fun SheetMenuItem(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    danger: Boolean = false,
    leadingIcon: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val ink = if (danger) palette.danger else palette.ink
    val shape = RoundedCornerShape(SikemuxRadius.card)

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 52.dp)
                .clip(shape)
                .background(if (pressed) palette.active else palette.raised)
                .border(1.dp, palette.border, shape)
                .clickable(
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = null,
                    onClick = onClick,
                )
                .padding(horizontal = SikemuxSpace.s3h),
    ) {
        if (leadingIcon != null) {
            CompositionLocalProvider(LocalContentColor provides ink) {
                leadingIcon()
            }
        }
        Text(
            text = label,
            style = typography.row,
            color = ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
    }
}
