package com.nodelike.sikemux.chat.transcript

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.WorkFold
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun WorkFoldBlock(
    look: RowLook,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val fold = look.summary ?: return
    val stretch = fold.stretch
    val quiet = ctx.detail.normalized() == ChatDetail.QUIET
    if (stretch == null || quiet) {
        WorkFoldLine(
            said = remember(fold) { (0..FOLD_TIGHTEST).map { foldWords(fold, it) }.distinct() },
            open = look.workOpen,
            ctx = ctx,
            onToggle = { callbacks.onToggleWork(fold.id) },
        )
    }
    if (stretch == null) return
    val reduced = SikemuxTheme.reducedMotion
    AnimatedVisibility(
        visible = !quiet || look.workOpen,
        enter =
            expandVertically(SikemuxMotion.fluid(reduced)) +
                fadeIn(tween(if (reduced) 0 else SikemuxMotion.DUR_2_MS)),
        exit =
            shrinkVertically(SikemuxMotion.snappy(reduced)) +
                fadeOut(tween(if (reduced) 0 else SikemuxMotion.DUR_1_MS)),
    ) {
        WorkTrace(stretch = stretch, rows = look.stretchRows, ctx = ctx, callbacks = callbacks)
    }
}

private const val FOLD_TIGHTEST = 3

// What a fold line says: how long it worked, then what it took. A quiet stretch counts its wakes, its tool calls
// and the messages among what woke it; each step of `tight` says less: `wakes` alone, then `calls` alone, then
// no messages.
private fun foldWords(
    fold: WorkFold,
    tight: Int,
): List<String> {
    val stretch =
        fold.stretch
            ?: return listOfNotNull(
                ChatWords.worked(fold.took, fold.thought),
                fold.calls.takeIf { it > 0L }?.let { ChatWords.calls(it.toInt()) },
            )
    val calls = stretch.calls.toInt()
    val wake = if (tight > 0) "wake" else "background wake"
    return listOfNotNull(
        ChatWords.worked(stretch.took, false),
        stretch.wakes?.size?.takeIf { it > 0 }?.let { ChatWords.counted(it, wake) },
        calls.takeIf { it > 0 }?.let { if (tight > 1) ChatWords.callCount(it) else ChatWords.calls(it) },
        stretch.messages?.takeIf { it > 0L && tight < FOLD_TIGHTEST }?.let { ChatWords.counted(it.toInt(), "message") },
    )
}

// The line a finished turn folds behind, as on the Mac: the agent's mark, what it says, a chevron, and a hairline
// under it the width of the column.
@Composable
internal fun WorkFoldLine(
    said: List<List<String>>,
    open: Boolean,
    ctx: TranscriptRowContext,
    onToggle: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val ink = palette.ink.mixedWith(palette.inkDim, 0.6f)
    val turn by animateFloatAsState(
        targetValue = if (open) 90f else 0f,
        animationSpec = SikemuxMotion.snappy(SikemuxTheme.reducedMotion),
        label = "workFoldChevron",
    )
    Column(modifier = modifier.fillMaxWidth().padding(top = 8.dp, bottom = 4.dp)) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .height(24.dp)
                    .pressFill(pressed, palette.active)
                    .clickable(interactionSource = interaction, indication = null, role = Role.Button) {
                        Haptics.treeFold(!open)
                        onToggle()
                    }
                    .semantics { stateDescription = if (open) "expanded" else "collapsed" },
        ) {
            AgentMarkIcon(provider = ctx.provider, chief = ctx.chief, sizeDp = TRACE_NODE_WIDTH.value, face = ctx.face)
            FoldWords(said = said, ink = ink, modifier = Modifier.weight(1f, fill = false))
            BrandMark(
                vector = PhoneIcons.Chevron,
                size = 10.dp,
                tint = ink.copy(alpha = 0.7f),
                modifier = Modifier.rotate(turn),
            )
        }
        Hairline(color = palette.ink.copy(alpha = 0.14f), modifier = Modifier.padding(top = 4.dp))
    }
}

// The first way of saying the line that the column has room for, the whole one first; the last one where none fits.
@Composable
private fun FoldWords(
    said: List<List<String>>,
    ink: Color,
    modifier: Modifier = Modifier,
) {
    val style = SikemuxTheme.typography.ui(12.5f)
    val measurer = rememberTextMeasurer()
    BoxWithConstraints(modifier = modifier) {
        val room = constraints.maxWidth
        val gap = with(LocalDensity.current) { 8.dp.roundToPx() }
        val words =
            remember(said, room, gap, style) {
                val wide = { word: String -> measurer.measure(word, style, maxLines = 1).size.width }
                val between = wide("·") + 2 * gap
                said.firstOrNull { it.sumOf(wide) + (it.size - 1) * between <= room } ?: said.last()
            }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
            words.forEachIndexed { at, word ->
                if (at > 0) Text(text = "·", style = style, color = ink)
                Text(
                    text = word,
                    style = style,
                    color = ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = if (at == words.lastIndex) Modifier.weight(1f, fill = false) else Modifier,
                )
            }
        }
    }
}

// The fill reaches past the text on both sides, so the words stay on the column's edge.
internal fun Modifier.pressFill(
    pressed: Boolean,
    color: Color,
    bleed: Dp = 6.dp,
    radius: Dp = 6.dp,
): Modifier =
    drawBehind {
        if (pressed) {
            val out = bleed.toPx()
            drawRoundRect(
                color = color,
                topLeft = Offset(-out, 0f),
                size = Size(size.width + out * 2f, size.height),
                cornerRadius = CornerRadius(radius.toPx()),
            )
        }
    }
