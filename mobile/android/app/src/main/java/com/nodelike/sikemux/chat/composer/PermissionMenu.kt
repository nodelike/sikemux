package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.compose.ui.window.PopupProperties
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

private val WIDEST = 340.dp

/** The agent's other answers, over the card, so what it asks and what stands under it stay in sight. */
@Composable
internal fun MoreAnswersMenu(
    answers: List<PermissionAnswer>,
    onDismiss: () -> Unit,
    onAnswer: (PermissionAnswer) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val gap = with(LocalDensity.current) { SikemuxSpace.s2.roundToPx() }
    Popup(
        popupPositionProvider = remember(gap) { AboveCard(gap) },
        onDismissRequest = onDismiss,
        properties = PopupProperties(focusable = true),
    ) {
        Surface(
            shape = RoundedCornerShape(SikemuxRadius.row),
            color = palette.raised,
            border = BorderStroke(1.dp, palette.borderStrong),
            shadowElevation = 6.dp,
        ) {
            Column(modifier = Modifier.widthIn(max = WIDEST).width(IntrinsicSize.Max)) {
                answers.forEach { answer ->
                    DropdownMenuItem(
                        text = {
                            Text(answer.label, style = SikemuxTheme.typography.ui(14f), color = palette.ink)
                        },
                        onClick = { onAnswer(answer) },
                    )
                }
            }
        }
    }
}

@Immutable
private data class AboveCard(val gap: Int) : PopupPositionProvider {
    override fun calculatePosition(
        anchorBounds: IntRect,
        windowSize: IntSize,
        layoutDirection: LayoutDirection,
        popupContentSize: IntSize,
    ): IntOffset =
        IntOffset(
            x = (anchorBounds.right - gap - popupContentSize.width).coerceAtLeast(0),
            y = (anchorBounds.top - gap - popupContentSize.height).coerceAtLeast(0),
        )
}
