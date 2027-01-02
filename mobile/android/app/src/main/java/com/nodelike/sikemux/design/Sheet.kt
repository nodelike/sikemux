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
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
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
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

private val SHEET_TOP_GAP = 24.dp

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SikemuxSheet(
    onDismissRequest: () -> Unit,
    modifier: Modifier = Modifier,
    sheetState: SheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
    header: (@Composable ColumnScope.() -> Unit)? = null,
    footer: (@Composable ColumnScope.() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val palette = SikemuxTheme.palette
    PauseBackdropEffect(active = true)

    val sheetShape = RoundedCornerShape(topStart = SikemuxRadius.sheet, topEnd = SikemuxRadius.sheet)
    ModalBottomSheet(
        onDismissRequest = onDismissRequest,
        sheetState = sheetState,
        modifier =
            Modifier
                .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top))
                .padding(top = SHEET_TOP_GAP)
                .then(modifier),
        shape = sheetShape,
        containerColor = palette.overlay,
        contentColor = palette.ink,
        scrimColor = Color(0x9E09090B),
        contentWindowInsets = { WindowInsets.safeDrawing.only(WindowInsetsSides.Bottom) },
        dragHandle = {
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .drawWithContent {
                            drawContent()
                            val strokePx = 1.dp.toPx()
                            val radiusPx = SikemuxRadius.sheet.toPx()
                            clipRect(bottom = radiusPx) {
                                drawRoundRect(
                                    color = palette.border,
                                    topLeft = Offset(strokePx / 2f, strokePx / 2f),
                                    size = Size(size.width - strokePx, radiusPx * 2f),
                                    cornerRadius = CornerRadius(radiusPx, radiusPx),
                                    style = Stroke(width = strokePx),
                                )
                            }
                        }
                        .padding(top = 10.dp, bottom = 10.dp),
            ) {
                Box(
                    modifier =
                        Modifier
                            .size(width = 34.dp, height = 4.dp)
                            .clip(CircleShape)
                            .background(palette.borderStrong),
                )
            }
        },
    ) {
        DialogBarIcons(dimmedTop = true)
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = SikemuxSpace.s4)
                    .padding(bottom = SikemuxSpace.s3),
        ) {
            header?.invoke(this)
            if (header != null || footer != null) {
                Column(
                    modifier = Modifier.fillMaxWidth().weight(1f, fill = false),
                    content = content,
                )
            } else {
                content()
            }
            footer?.invoke(this)
        }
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
