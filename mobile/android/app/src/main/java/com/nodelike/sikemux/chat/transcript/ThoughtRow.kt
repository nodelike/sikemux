package com.nodelike.sikemux.chat.transcript

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun ThoughtPartRow(
    partId: String,
    text: String,
    tree: PartTree?,
    last: Boolean,
    rowCrew: TranscriptCrew,
    whyChips: List<WhyChip>,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
    modifier: Modifier = Modifier,
) {
    val words = remember(text) { text.trim() }
    if (words.isEmpty()) return
    val detail = ctx.detail.normalized()
    if (detail == ChatDetail.QUIET) {
        QuietThoughtBlock(
            partId = partId,
            words = words,
            tree = tree,
            last = last,
            rowCrew = rowCrew,
            whyChips = whyChips,
            ctx = ctx,
            mdCallbacks = mdCallbacks,
            modifier = modifier,
        )
        return
    }
    FoldableThoughtRow(
        partId = partId,
        words = words,
        tree = tree,
        last = last,
        defaultOpen = detail == ChatDetail.FULL,
        rowCrew = rowCrew,
        whyChips = whyChips,
        ctx = ctx,
        mdCallbacks = mdCallbacks,
        modifier = modifier,
    )
}

@Composable
private fun QuietThoughtBlock(
    partId: String,
    words: String,
    tree: PartTree?,
    last: Boolean,
    rowCrew: TranscriptCrew,
    whyChips: List<WhyChip>,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val rule = palette.ink.copy(alpha = 0.14f)
    Box(
        modifier =
            modifier
                .fillMaxWidth()
                .padding(vertical = 6.dp)
                .drawBehind {
                    val stroke = 2.dp.toPx()
                    drawLine(
                        color = rule,
                        start = Offset(stroke / 2f, 0f),
                        end = Offset(stroke / 2f, size.height),
                        strokeWidth = stroke,
                    )
                }
                .padding(start = 10.dp),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(3.dp), modifier = Modifier.fillMaxWidth()) {
            Text(text = "Thought", style = typography.ui(11.5f, FontWeight.Medium), color = palette.inkFaint)
            ThoughtBody(partId, words, tree, last, rowCrew, whyChips, ctx, mdCallbacks)
        }
    }
}

@Composable
private fun FoldableThoughtRow(
    partId: String,
    words: String,
    tree: PartTree?,
    last: Boolean,
    defaultOpen: Boolean,
    rowCrew: TranscriptCrew,
    whyChips: List<WhyChip>,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val foldKey = FoldKeys.thought(partId)
    val open = ctx.isFoldOpen(foldKey, defaultOpen)
    val preview = remember(words) { ChatDetailFolding.thoughtPreview(words) }
    val rule = palette.ink.copy(alpha = 0.14f)

    Column(modifier = modifier.fillMaxWidth().padding(vertical = 4.dp)) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .heightIn(min = 24.dp)
                    .clickable(role = Role.Button) {
                        Haptics.treeFold(!open)
                        ctx.setFold(foldKey, !open)
                    },
        ) {
            BrandMark(
                vector = PhoneIcons.Chevron,
                size = 10.dp,
                tint = palette.inkFaint,
                modifier = Modifier.rotate(if (open) 90f else 0f),
            )
            Text(text = "Thought", style = typography.ui(12.5f, FontWeight.Medium), color = palette.inkDim)
            if (!open && preview != null) {
                Text(
                    text = preview,
                    style = typography.ui(12.5f),
                    color = palette.inkFaint,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            }
        }
        AnimatedVisibility(
            visible = open,
            enter = expandVertically(tween(150)) + fadeIn(tween(120)),
            exit = shrinkVertically(tween(120)) + fadeOut(tween(100)),
        ) {
            Box(
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .padding(start = 6.dp, top = 4.dp, bottom = 2.dp)
                        .drawBehind {
                            val stroke = 2.dp.toPx()
                            drawLine(
                                color = rule,
                                start = Offset(stroke / 2f, 0f),
                                end = Offset(stroke / 2f, size.height),
                                strokeWidth = stroke,
                            )
                        }
                        .padding(start = 10.dp),
            ) {
                ThoughtBody(partId, words, tree, last, rowCrew, whyChips, ctx, mdCallbacks)
            }
        }
    }
}

@Composable
private fun ThoughtBody(
    partId: String,
    words: String,
    tree: PartTree?,
    last: Boolean,
    rowCrew: TranscriptCrew,
    whyChips: List<WhyChip>,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
) {
    LaunchedEffect(partId, last) {
        if (last) ctx.markWatched(partId, true)
    }
    LongMarkdownText(
        id = partId,
        text = words,
        tree = tree,
        live = last,
        style = ProseStyle.thought(SikemuxTheme.palette),
        crew = rowCrew,
        whyChips = whyChips,
        marks = ctx.finding?.marks(partId),
        watched = partId in ctx.watchedParts,
        isWholeOpen = ctx.isFoldOpen(FoldKeys.whole(partId), false),
        onShowWhole = { ctx.setFold(FoldKeys.whole(partId), true) },
        callbacks = mdCallbacks,
    )
}
