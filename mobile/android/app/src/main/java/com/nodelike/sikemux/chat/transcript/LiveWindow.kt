package com.nodelike.sikemux.chat.transcript

import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.EaseOut
import androidx.compose.animation.core.tween
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.fadeScrollEdges
import com.nodelike.sikemux.haptics.Haptics

private const val GROW_MS = 320

// Three lines and the space over them. Past that the window stands still and its lines move.
private val CAP = 100.dp
private val ABOVE = 4.dp
private val FADE_HEAD = 26.dp
private val FADE_FOOT = 14.dp

// Lines passed out at the top are let go this many at a time, once nothing moves.
private const val KEPT = 8
private const val MOST = 24

// The newest of the running work under its line, as tall as its lines up to the cap. Pressing it opens the whole trace.
// The keyboard folds it, leaving its line.
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun LiveWindow(
    live: LiveLine?,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val still = SikemuxTheme.reducedMotion
    val thought = live?.peek?.takeIf { live.thinking }
    val typing = WindowInsets.isImeVisible
    val shown = live != null && !live.open && !typing && (thought != null || live.calls.isNotEmpty())
    Box(modifier = Modifier.fillMaxWidth().animateContentSize(tween(if (still) 0 else GROW_MS, easing = EaseOut))) {
        if (shown) LiveLines(live.calls, thought, still, ctx, callbacks)
    }
}

@Composable
private fun LiveLines(
    calls: List<ChatPart.Tool>,
    thought: String?,
    still: Boolean,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val scroll = rememberScrollState(Int.MAX_VALUE)
    var from by remember { mutableIntStateOf((calls.size - KEPT).coerceAtLeast(0)) }
    val drawn = calls.drop(from.coerceAtMost((calls.size - KEPT).coerceAtLeast(0)))
    val verb = verbWidth(drawn.maxOfOrNull { ChatWords.toolKind(it.tool).length } ?: 0)
    val scope =
        remember(ctx, callbacks, verb) {
            TraceScope(ctx, callbacks, callbacks.markdownCallbacks(ctx), ctx.crew, emptyList(), verb)
        }
    LaunchedEffect(scroll.maxValue, calls.size) {
        if (still) {
            scroll.scrollTo(scroll.maxValue)
        } else {
            scroll.animateScrollTo(scroll.maxValue, tween(GROW_MS, easing = EaseOut))
        }
        if (calls.size - from > MOST) from = calls.size - KEPT
    }
    val rail = rememberTraceRail()
    Box(
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(max = CAP)
                .clickable(
                    interactionSource = null,
                    indication = null,
                    onClickLabel = "Show all the work",
                ) {
                    Haptics.treeFold(true)
                    callbacks.onToggleLive()
                }
                .fadeScrollEdges(scroll, FADE_HEAD, FADE_FOOT)
                .verticalScroll(scroll, enabled = false),
    ) {
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .traceRail(rail, fromAbove = true, below = true)
                    .padding(start = TRACE_INSET, top = ABOVE),
        ) {
            drawn.forEachIndexed { index, call ->
                key(call.partId) {
                    val newest = thought == null && index == drawn.lastIndex
                    TraceCallRow(
                        part = call,
                        scope = scope,
                        modifier = Modifier.traceMark(rail, TraceMark.TICK, TRACE_ROW_HEIGHT / 2, newest),
                        opens = false,
                    )
                }
            }
            thought?.let {
                Box(
                    contentAlignment = Alignment.CenterStart,
                    modifier =
                        Modifier
                            .height(TRACE_ROW_HEIGHT)
                            .traceMark(rail, TraceMark.DOT, TRACE_ROW_HEIGHT / 2, true),
                ) {
                    LatestThought(it)
                }
            }
        }
    }
}
