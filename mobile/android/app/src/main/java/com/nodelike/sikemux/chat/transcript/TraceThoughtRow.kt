package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

// Compose trims the first and last line by default; a trace row keeps its whole 18 line.
private val wholeLine = LineHeightStyle(LineHeightStyle.Alignment.Center, LineHeightStyle.Trim.None)

// Two lines on a wide screen never hold more than this, so a long thought is not measured whole to show its start.
private const val CLOSED_CHARS = 600

// What the agent thought between its calls, as plain quiet words: two lines of it until pressed.
@Composable
internal fun TraceThoughtRow(
    partId: String,
    text: String,
    tree: PartTree?,
    last: Boolean,
    whole: Boolean,
    scope: TraceScope,
    modifier: Modifier = Modifier,
) {
    val words = remember(text) { ChatDetailFolding.plainThought(text) }
    if (words.isEmpty()) return
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val ctx = scope.ctx
    LaunchedEffect(partId, last) { if (last) ctx.markWatched(partId, true) }
    val foldKey = FoldKeys.more(partId)
    val found = ctx.finding?.marks(partId) != null
    val open = whole || found || ctx.isFoldOpen(foldKey, false)
    val start = remember(words) { words.take(CLOSED_CHARS).replace(blankRun, " ") }
    var overflows by remember(partId) { mutableStateOf(false) }
    val toggles = !whole && !found && (open || overflows || words.length > CLOSED_CHARS)
    val tap =
        if (toggles) {
            Modifier.clickable(
                interactionSource = null,
                indication = null,
                role = Role.Button,
                onClickLabel = if (open) "Show less" else "Show more",
            ) {
                Haptics.treeFold(!open)
                ctx.setFold(foldKey, !open)
            }
        } else {
            Modifier
        }
    Row(
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = modifier.then(tap).fillMaxWidth().padding(vertical = 5.dp),
    ) {
        if (found) {
            ThoughtBody(partId, text.trim(), tree, last, scope, Modifier.weight(1f))
        } else {
            SelectionContainer(modifier = Modifier.weight(1f)) {
                Text(
                    text = if (open) words else start,
                    style = typography.ui(12f).copy(lineHeight = 18.sp, lineHeightStyle = wholeLine),
                    color = palette.tertiary,
                    maxLines = if (open) Int.MAX_VALUE else 2,
                    overflow = TextOverflow.Ellipsis,
                    onTextLayout = { layout -> if (!open) overflows = layout.hasVisualOverflow },
                )
            }
        }
        if (toggles) {
            Text(
                text = if (open) "less" else "more",
                style =
                    typography.ui(11.5f, FontWeight.Medium).copy(lineHeight = 18.sp, lineHeightStyle = wholeLine),
                color = palette.secondary,
                maxLines = 1,
                modifier = Modifier.align(Alignment.Bottom),
            )
        }
    }
}

private val blankRun = Regex("\\s+")

// The thought as written, for the one that holds what a find in the chat came to.
@Composable
private fun ThoughtBody(
    partId: String,
    words: String,
    tree: PartTree?,
    last: Boolean,
    scope: TraceScope,
    modifier: Modifier = Modifier,
) {
    val ctx = scope.ctx
    LongMarkdownText(
        id = partId,
        text = words,
        tree = tree,
        live = last,
        style = ProseStyle.thought(SikemuxTheme.palette),
        crew = scope.crew,
        whyChips = scope.whyChips,
        marks = ctx.finding?.marks(partId),
        watched = partId in ctx.watchedParts,
        isWholeOpen = ctx.isFoldOpen(FoldKeys.whole(partId), false),
        onShowWhole = { ctx.setFold(FoldKeys.whole(partId), true) },
        callbacks = scope.mdCallbacks,
        modifier = modifier,
    )
}
