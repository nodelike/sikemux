package com.nodelike.sikemux.chat.transcript

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.filterNotNull

private const val PEEK_READ_MS = 900L
private const val PEEK_STEP_MS = SikemuxMotion.DUR_3_MS

// The line over a turn's work: the running work's while it runs, then what it came to, drawn by the one call so it
// settles in place. What it folds opens under it.
@Composable
internal fun WorkFoldBlock(
    look: RowLook,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val fold = look.summary
    val live = look.liveLine
    if (fold == null && live == null) return
    WorkLine(
        said = remember(fold) { fold?.let(FoldWords::steps).orEmpty() },
        live = live,
        open = live?.open ?: look.workOpen,
        onToggle = { if (live != null) callbacks.onToggleLive() else fold?.let { callbacks.onToggleWork(it.id) } },
    ) {
        AgentMarkIcon(provider = ctx.provider, chief = ctx.chief, sizeDp = TRACE_NODE_WIDTH.value, face = ctx.face)
    }
    val stretch = fold?.stretch ?: return
    val reduced = SikemuxTheme.reducedMotion
    AnimatedVisibility(
        visible = look.workOpen,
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

// The running line where it heads no work: under the last row, with nothing to open.
@Composable
fun ActivityStatusLine(
    doing: DoingLine?,
    sinceMs: Long?,
    modifier: Modifier = Modifier,
) {
    WorkLine(said = emptyList(), live = LiveLine(doing = doing, sinceMs = sinceMs), modifier = modifier) {}
}

@Composable
private fun WorkLine(
    said: List<String>,
    live: LiveLine?,
    modifier: Modifier = Modifier,
    open: Boolean = false,
    onToggle: (() -> Unit)? = null,
    mark: @Composable () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val ink = palette.ink.mixedWith(palette.inkDim, 0.6f)
    val turn by animateFloatAsState(
        targetValue = if (open) 90f else 0f,
        animationSpec = SikemuxMotion.snappy(SikemuxTheme.reducedMotion),
        label = "workLineChevron",
    )
    val tap =
        if (onToggle == null) {
            Modifier
        } else {
            Modifier
                .clickable(interactionSource = interaction, indication = null, role = Role.Button) {
                    Haptics.treeFold(!open)
                    onToggle()
                }
                .semantics { stateDescription = if (open) "expanded" else "collapsed" }
        }
    Column(modifier = modifier.fillMaxWidth().padding(bottom = 4.dp)) {
        Box(
            contentAlignment = Alignment.BottomStart,
            modifier = Modifier.fillMaxWidth().height(44.dp).then(tap).padding(bottom = 4.dp),
        ) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(TRACE_RAIL_GAP),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.height(24.dp).pressFill(pressed, palette.active),
            ) {
                Box(contentAlignment = Alignment.Center, modifier = Modifier.size(TRACE_NODE_WIDTH)) {
                    if (live != null) LivingMatrix() else mark()
                }
                if (live != null) {
                    LiveWords(live = live, ink = ink, modifier = Modifier.weight(1f, fill = false))
                } else {
                    SettledWords(said = said, ink = ink, modifier = Modifier.weight(1f, fill = false))
                }
                if (onToggle != null) {
                    BrandMark(
                        vector = PhoneIcons.Chevron,
                        size = 10.dp,
                        tint = ink.copy(alpha = 0.7f),
                        modifier = Modifier.rotate(turn),
                    )
                }
            }
        }
        Hairline(color = palette.ink.copy(alpha = 0.14f))
        ThoughtPeek(peek = live?.peek?.takeIf { !open })
    }
}

@Composable
private fun LiveWords(
    live: LiveLine,
    ink: Color,
    modifier: Modifier = Modifier,
) {
    val style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium)
    val doing = live.doing
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier,
    ) {
        ShimmerText(
            text = doing?.verb ?: if (live.sinceMs == null) "Working" else "Working for",
            style = style,
            baseColor = ink,
            highlightColor = SikemuxTheme.palette.ink,
        )
        doing?.what?.let { what ->
            Text(
                text = what,
                style = style,
                color = ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
        }
        live.sinceMs?.let { since ->
            if (doing != null) Text(text = "·", style = style, color = ink)
            // Even digits, so the chevron after them stands still as they count.
            LiveElapsedSeconds(sinceMs = since, color = ink, style = style.copy(fontFeatureSettings = "tnum"))
        }
    }
}

@Composable
private fun ThoughtPeek(peek: String?) {
    AnimatedVisibility(
        visible = peek != null,
        enter = expandVertically(tween(180)) + fadeIn(tween(180)),
        exit = shrinkVertically(tween(140)) + fadeOut(tween(140)),
    ) {
        LatestThought(peek, Modifier.padding(start = TRACE_NODE_WIDTH + TRACE_RAIL_GAP, top = 5.dp))
    }
}

@Immutable
private data class PeekStep(val step: Int, val words: String)

// The next sentence rises in over the last, which stays long enough to read.
@Composable
private fun LatestThought(
    peek: String?,
    modifier: Modifier = Modifier,
) {
    val latest by rememberUpdatedState(peek)
    var shown by remember { mutableStateOf(PeekStep(0, peek.orEmpty())) }
    LaunchedEffect(Unit) {
        snapshotFlow { latest }.filterNotNull().collect { next ->
            val same = ThoughtSentences.same(shown.words, next)
            shown = PeekStep(if (same) shown.step else shown.step + 1, next)
            if (!same) delay(PEEK_READ_MS)
        }
    }
    val still = SikemuxTheme.reducedMotion
    AnimatedContent(
        targetState = shown,
        contentKey = { it.step },
        transitionSpec = {
            val motion =
                if (still) {
                    EnterTransition.None togetherWith ExitTransition.None
                } else {
                    (slideInVertically(tween(PEEK_STEP_MS)) { it / 2 } + fadeIn(tween(PEEK_STEP_MS)))
                        .togetherWith(
                            slideOutVertically(tween(PEEK_STEP_MS)) { -it / 2 } +
                                fadeOut(tween(PEEK_STEP_MS)),
                        )
                }
            motion using null
        },
        label = "latestThought",
        modifier = modifier.fillMaxWidth().clipToBounds(),
    ) { said ->
        Text(
            text = said.words,
            style = SikemuxTheme.typography.ui(12f),
            color = SikemuxTheme.palette.tertiary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

// The first way of saying the line that the column has room for; the shortest where none fits.
@Composable
private fun SettledWords(
    said: List<String>,
    ink: Color,
    modifier: Modifier = Modifier,
) {
    val style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium)
    val measurer = rememberTextMeasurer()
    BoxWithConstraints(modifier = modifier) {
        val room = constraints.maxWidth
        val words =
            remember(said, room, style, measurer) {
                said.firstOrNull { measurer.measure(it, style, maxLines = 1).size.width <= room }
                    ?: said.lastOrNull().orEmpty()
            }
        Text(text = words, style = style, color = ink, maxLines = 1, overflow = TextOverflow.Ellipsis)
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
